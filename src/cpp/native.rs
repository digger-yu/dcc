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
use crate::cpp::mangle::{CvBits, MangleType, TplSegment};
use crate::cpp::parser::{
    BinOpKind, ClassDecl, CppBody, CppDecl, CppExpr, CppStmt, DeclSpec, InitDeclarator, TemplateArgs,
    UnaryOpKind,
};
use crate::cpp::sema::{
    params_end_with_ellipsis, Access, ClassId, CxxLinkage, CxxSymbol, CxxSymbolKind, CxxType,
    IntKind, Sema, SymbolId,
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
    /// D(opts-diagnostic): 本实例**直接依赖**的类实例名 (D246 那条边)。
    ///
    /// `finalize_out` 的「类在前、函数在后」(D250) 只在 `out` 内部成立; 类实例一旦
    /// 下沉进命名空间节点 (见 [`merge_instantiated`]), 同锚点桶内的先后就被重排 ——
    /// 留在顶层的函数实例被插到那个命名空间节点**之前**, 于是函数体 (或签名) 引用
    /// 到的类在定义点之前就出现 (`invalid use of incomplete type`)。
    ///
    /// 这张表就是判「谁必须落在谁之后」的真源: 只有**确实依赖**某个下沉类实例的
    /// 实例才需要让位, 否则一让位就会把别的调用点甩到定义之前
    /// (`undeclared identifier: __dcc_tplfn_std_move_17_string`)。
    class_deps: Vec<String>,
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

/// D(opts-diagnostic) / D423: 调用点改写出的函数实例 C 名, 与发射侧
/// [`TemplateResolver::ensure_fn_instance`] **同一份** `fold_args` 结果。
///
/// [temp.type]/1: 同一个特化由**补全后的实参表**决定, 别名换了写法类型没换。
/// `fold_args` 会把 `Class("std::string")` 沿全局 `typedef std::string string;`
/// 折成 `Class("string")`; 发射侧正是用折后实参算去重 key 和定义名
/// (`__dcc_tplfn_std_move_17_string`), 而调用点此前直接拿未折的 `resolved`
/// 拼名 (`__dcc_tplfn_std_move_17_std_string`) —— 同一特化两个 C 名, 于是
/// `undeclared identifier: __dcc_tplfn_std_move_17_std_string`。
/// 名字拼写这一事实只在这里写一份: 所有「改写调用为实例名」的点都走它。
fn folded_fn_inst_c_name(
    reg: &TemplateRegistry,
    name: &str,
    cand: usize,
    args: &[MangleType],
) -> String {
    let folded = reg.fold_args(args);
    tplfn_c_name(name, cand, &folded)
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
    // D595: 全局作用域直接引入的具名常量 (`enum { … }` / `constexpr int k = …`) 也要有账,
    // 否则「外层作用域」这一问从最外面那一层就断了 (见 `TemplateRegistry::scope_consts`)。
    reg.index_scope_consts("", decls);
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

/// `DCC_TPL_DEPS` 打开时是否打印依赖边来路 (见 [`TplResolver::finalize_out`])。
fn dbg_deps() -> bool {
    std::env::var_os("DCC_TPL_DEPS").is_some()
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
        // D374: 非成员运算符模板的实体名与普通运算符符号同一真源
        // (`operator` + `identity_suffix`)。
        CppDecl::OperatorFn {
            class: None,
            op,
            ..
        } => Some(format!("operator{}", op.identity_suffix())),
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
            if let CppDecl::Typedef { name, target, .. } = &**decl {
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
                    // D374: 默认式是按这条声明的形参名写的; 名字表随之一起记下
                    // (`binary_traits` 的默认要代入 T1/T2, 靠反推钉不出两个槽位)。
                    let param_names: Vec<String> =
                        params.params.iter().map(|p| p.name.clone()).collect();
                    reg.fwd_class_templates
                        .entry(name.clone())
                        .or_default()
                        .note(ns_prefix, required, total, defaults, param_names);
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
            // D595: 命名空间作用域的枚举量 / 具名常量同样要有账 (`namespace wi {
            // enum precision_type { … }; }` 的 `wi::VAR_PRECISION` 就记在这里)。
            // 匿名 namespace (`inner == ns_prefix`) 重复登记是幂等的 (表只增不改)。
            reg.index_scope_consts(&inner, body);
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
        CppDecl::Typedef { name, target, .. } => {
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
            param_defaults,
            trailing_ret_type,
            is_static,
            is_inline: _,
            is_const,
            is_volatile,
        } => CppDecl::FreeFn {
            ret: ret.clone(),
            name: new_name,
            params: params.clone(),
            // D387: 单态化不得丢掉默认实参表 —— 调用点补位读的就是这一份。
            param_defaults: param_defaults.clone(),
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
            // D426: 类体内成员模板的尾缀 cv 跟着实例走 (成员调用点 `const` 的判据)。
            is_const: *is_const,
            is_volatile: *is_volatile,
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
            param_defaults,
            is_const,
            is_volatile,
            ..
        } => CppDecl::FreeFn {
            ret: ret.clone(),
            name: new_name,
            params: params.clone(),
            param_defaults: param_defaults.clone(),
            body: body.clone(),
            is_noexcept: *is_noexcept,
            trailing_ret_type: None,
            is_static: false,
            is_inline: true,
            // D426: 形虽按自由函数发出, cv 是实体的属性, 物化回成员形状时要用。
            is_const: *is_const,
            is_volatile: *is_volatile,
        },
        // D374: **非成员运算符模板**的特化是一个普通函数实体 ([temp.inst]/1);
        // 它没有 `this`, 与 `MemberFn` 那一支同法按顶层 `FreeFn` 发出 —— sema 的
        // 运算符决议与链接层都不用为「模板实例」开第二条路。`is_static` 沿用源模板
        // 的链接性 (命名空间作用域 `static operator…` = 内部链接), 与 `FreeFn` 同判据。
        CppDecl::OperatorFn {
            class: None,
            op: _,
            params,
            body,
            ret,
            is_static,
            ..
        } => CppDecl::FreeFn {
            ret: ret.clone(),
            name: new_name,
            params: params.clone(),
            param_defaults: Vec::new(),
            body: body.clone(),
            is_noexcept: false,
            trailing_ret_type: None,
            is_static: *is_static,
            is_inline: true,
            // 运算符模板的实体没有 cv 限定 (转换运算符的 const 由 OperatorFn 自己的
            // 形参/返回形状承载, 不走 FreeFn 这两位)。
            is_const: false,
            is_volatile: false,
        },
        other => other.clone(),
    }
}

/// D317: 预折趟里给表达式定出的**值类别** ([basic.value]/1) ——
/// `decltype(e)` 的第三条规则只问这个, 不看类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ValCat {
    Lvalue,
    Xvalue,
    Prvalue,
}

/// D317: 预折趟里一个表达式的类型 + 值类别。
#[derive(Debug, Clone)]
struct Typed {
    ty: MangleType,
    cat: ValCat,
}

impl Typed {
    fn prvalue(ty: MangleType) -> Self {
        Self {
            ty,
            cat: ValCat::Prvalue,
        }
    }
    fn of_type(ty: MangleType) -> Self {
        let cat = match ty {
            MangleType::Reference { .. } => ValCat::Lvalue,
            MangleType::RvalueReference { .. } => ValCat::Xvalue,
            _ => ValCat::Prvalue,
        };
        Self { ty, cat }
    }
}

/// D317: 预折趟的剥引用 ([expr.ref]/4 的 lhs 是 glvalue): 与
/// [`RefSink::member_access_object_type`] 同一判据, 但只做值类别归一。
fn peel_refs_for_fold(t: MangleType) -> MangleType {
    let mut t = t;
    loop {
        match t {
            MangleType::Reference { to, .. } | MangleType::RvalueReference { to, .. } => t = *to,
            other => return other,
        }
    }
}

/// [conv.prom]: 整型提升后的小整型都变成 `int`。
fn promote_int(t: MangleType) -> MangleType {
    match arith_kind(&t) {
        Some(ArithKind::Int { rank, .. }) if rank < 4 => MangleType::Int,
        _ => t,
    }
}

/// 预折趟做算术类型归一所需的最少信息: 整数按 rank + 符号, 浮点按 rank。
#[derive(Debug, Clone, Copy)]
enum ArithKind {
    Int { rank: u8, unsigned: bool },
    Float { rank: u8 },
}

fn arith_kind(t: &MangleType) -> Option<ArithKind> {
    use MangleType::*;
    Some(match t {
        Bool => ArithKind::Int {
            rank: 0,
            unsigned: true,
        },
        Char | Schar => ArithKind::Int {
            rank: 1,
            unsigned: false,
        },
        Uchar => ArithKind::Int {
            rank: 1,
            unsigned: true,
        },
        Short => ArithKind::Int {
            rank: 2,
            unsigned: false,
        },
        Ushort | Char16 => ArithKind::Int {
            rank: 2,
            unsigned: true,
        },
        Int | Wchar => ArithKind::Int {
            rank: 4,
            unsigned: false,
        },
        Uint | Char32 => ArithKind::Int {
            rank: 4,
            unsigned: true,
        },
        Long => ArithKind::Int {
            rank: 5,
            unsigned: false,
        },
        Ulong => ArithKind::Int {
            rank: 5,
            unsigned: true,
        },
        LongLong => ArithKind::Int {
            rank: 6,
            unsigned: false,
        },
        UlongLong => ArithKind::Int {
            rank: 6,
            unsigned: true,
        },
        Int128 => ArithKind::Int {
            rank: 7,
            unsigned: false,
        },
        UInt128 => ArithKind::Int {
            rank: 7,
            unsigned: true,
        },
        Float => ArithKind::Float { rank: 0 },
        Double => ArithKind::Float { rank: 1 },
        LongDouble => ArithKind::Float { rank: 2 },
        _ => return None,
    })
}

/// [expr.arith.conv]/1: 常用算术转换的公共类型。
///
/// rank 模型下 `long` 能表示全部 `unsigned int`、`__int128` 能表示全部
/// `unsigned long long` (x86-64 LP64 的实测事实), 所以「rank 大者胜」;
/// 同 rank 有符号/无符号相混才是无符号。枚举/类类型一律 `None` (不猜)。
fn usual_arith(a: &MangleType, b: &MangleType) -> Option<MangleType> {
    let a = promote_int(a.clone());
    let b = promote_int(b.clone());
    match (arith_kind(&a)?, arith_kind(&b)?) {
        (ArithKind::Float { rank: ra }, ArithKind::Float { rank: rb }) => {
            Some(if ra >= rb { a } else { b })
        },
        (ArithKind::Float { .. }, ArithKind::Int { .. }) => Some(a),
        (ArithKind::Int { .. }, ArithKind::Float { .. }) => Some(b),
        (ArithKind::Int { rank: ra, unsigned: ua }, ArithKind::Int { rank: rb, unsigned: ub }) => {
            if ra != rb {
                Some(if ra > rb { a } else { b })
            } else if ua || ub {
                Some(if ua { a } else { b })
            } else {
                Some(a)
            }
        },
    }
}

/// D317: 预折趟调用类型推断用的一条函数签名。
///
/// 为什么需要**单独**一张表: 收集器 (`collect_template_refs_from_decl`) 没有
/// `CppDecl::Template` 臂 (模板体不参与实例化收集), 而 `TplEnv` 只索引普通
/// `FreeFn` —— 于是 `decltype(add(c, v))` 里的 `add` (函数模板) 与
/// `decltype(f(x))` 里的 `f` (auto 返回) 都没有类型可问。表只服务预折这一趟,
/// 存的是**参数名的词法环境 + 返回类型 + return 操作数**, 不改任何既有收集口径。
#[derive(Debug, Clone)]
struct DecltypeFnSig {
    params: Vec<(String, MangleType)>,
    /// 声明里写的返回类型 (可能是 [`MangleType::Auto`] / `DecltypeAuto` /
    /// `DecltypeOf`)。
    ret: MangleType,
    /// `auto f() -> Ret` 的尾置返回类型。
    trailing: Option<MangleType>,
    /// 体里所有 `return expr;` 的操作数 (auto / decltype(auto) 的推导输入)。
    returns: Vec<CppExpr>,
    /// 函数模板的**纯类型**形参名; 空 = 非模板。
    tpl_params: Vec<String>,
}

/// D317: 预折趟的函数签名表 (名 → 各重载)。
fn build_decltype_fn_sigs(decls: &[CppDecl]) -> HashMap<String, Vec<DecltypeFnSig>> {
    let mut out = HashMap::new();
    collect_decltype_fn_sigs(decls, &mut out);
    out
}

fn collect_decltype_fn_sigs(
    decls: &[CppDecl],
    out: &mut HashMap<String, Vec<DecltypeFnSig>>,
) {
    for d in decls {
        match d {
            CppDecl::FreeFn {
                ret,
                name,
                params,
                body,
                trailing_ret_type,
                ..
            } => push_decltype_fn_sig(out, name, ret, params, body, trailing_ret_type.as_ref(), &[]),
            CppDecl::Template { params: targs, decl, .. } => {
                if std::env::var_os("DCC_D317_DEBUG").is_some() {
                    eprintln!(
                        "[d317] template params={:?} decl={}",
                        targs.params.iter().map(|p| p.name.clone()).collect::<Vec<_>>(),
                        match &**decl {
                            CppDecl::FreeFn { name, .. } => format!("FreeFn({})", name),
                            other => format!("{:?}", std::mem::discriminant(other)),
                        }
                    );
                }
                // 带包 / 非类型 / 模板模板形参的签名不做调用类型推断: `substitute_type`
                // 只认类型形参, 替错比不替更糟 (静默错值)。这是保守假阴性。
                //
                // 注意 `TemplateParam::template_params` 不能用来判「模板模板形参」:
                // parser 的 G11 启发式对 `typename T` 同样填 `Some(1)` (见
                // `parse_template_param`), 只有 `non_type`/`is_pack` 是可靠位。
                let plain = targs
                    .params
                    .iter()
                    .all(|p| !p.is_pack && p.non_type.is_none());
                if !plain {
                    if std::env::var_os("DCC_D317_DEBUG").is_some() {
                        eprintln!("[d317] template not plain: {:?}", targs.params.iter().map(|p| (p.name.clone(), p.non_type.is_some(), p.is_pack, p.template_params)).collect::<Vec<_>>());
                    }
                    continue;
                }
                let names: Vec<String> = targs.params.iter().map(|p| p.name.clone()).collect();
                if let CppDecl::FreeFn {
                    ret,
                    name,
                    params,
                    body,
                    trailing_ret_type,
                    ..
                } = &**decl
                {
                    push_decltype_fn_sig(
                        out,
                        name,
                        ret,
                        params,
                        body,
                        trailing_ret_type.as_ref(),
                        &names,
                    );
                }
            },
            CppDecl::Namespace { body, .. } | CppDecl::InlineNamespace { body, .. } => {
                collect_decltype_fn_sigs(body, out)
            },
            CppDecl::ExportBlock(body) => collect_decltype_fn_sigs(body, out),
            CppDecl::RawExternC(_, body) => collect_decltype_fn_sigs(body, out),
            _ => {},
        }
    }
}

fn push_decltype_fn_sig(
    out: &mut HashMap<String, Vec<DecltypeFnSig>>,
    name: &str,
    ret: &MangleType,
    params: &[(String, MangleType)],
    body: &CppBody,
    trailing: Option<&MangleType>,
    tpl_params: &[String],
) {
    if name.is_empty() {
        return;
    }
    let mut returns = Vec::new();
    if !body.is_decl {
        collect_returns_from_body(body, &mut returns);
    }
    out.entry(name.to_string()).or_default().push(DecltypeFnSig {
        params: params.to_vec(),
        ret: ret.clone(),
        trailing: trailing.cloned(),
        returns,
        tpl_params: tpl_params.to_vec(),
    });
}

fn collect_returns_from_body(body: &CppBody, out: &mut Vec<CppExpr>) {
    for s in &body.stmts {
        collect_returns_from_stmt(s, out);
    }
}

fn collect_returns_from_stmt(s: &CppStmt, out: &mut Vec<CppExpr>) {
    match s {
        CppStmt::Return(Some(e)) => out.push(e.clone()),
        CppStmt::If { then, els, .. } | CppStmt::IfConstexpr { then, els, .. } => {
            collect_returns_from_body(then, out);
            if let Some(e) = els {
                collect_returns_from_body(e, out);
            }
        },
        CppStmt::While { body, .. }
        | CppStmt::DoWhile { body, .. }
        | CppStmt::For { body, .. }
        | CppStmt::RangeFor { body, .. } => collect_returns_from_body(body, out),
        CppStmt::Block(b) => collect_returns_from_body(b, out),
        CppStmt::Switch { arms, .. } => {
            for (_, b) in arms {
                collect_returns_from_body(b, out);
            }
        },
        CppStmt::Try { body, catches } => {
            collect_returns_from_body(body, out);
            for c in catches {
                collect_returns_from_body(&c.body, out);
            }
        },
        CppStmt::Labeled { stmt, .. } | CppStmt::ThisMember(_, stmt) => {
            collect_returns_from_stmt(stmt, out)
        },
        CppStmt::ExternDecl(inner) => collect_returns_from_stmt(inner, out),
        _ => {},
    }
}

/// D317: 在**任何一份**模板实参参与身份判定之前, 把每个 `decltype(名字)` 折成它所
/// 表示的那个类型, 记在共享的延迟节点上 ([`crate::cpp::mangle::DeferredDecltype`])。
///
/// WHY 必须是独立的一趟 (而不是「谁查谁折」): 注册表在一趟开始**之前**就带着全体
/// 特化的实参表 (`full_specs` / `partials` / 模板默认实参), 于是处理第 5 条声明时就
/// 可能折叠第 9 条声明里写的 decltype。那一刻节点还没被走到 → 键算成 `decltype_c`;
/// 等第 9 条被走到再补记, sema 那侧的查找键已经是 `int` —— 同一个特化两枚实体名
/// (D170 红线), 缺陷只是从「值错」换成「查不到实例」, 一样是静默。预折把**写**排在
/// 第一次**读**之前, 答案对整条管线因此是一次性的、与处理顺序无关的。
///
/// WHY 复用收集器而不是另写一份作用域走查: 词法作用域的进出 (形参遮蔽局部、块出界
/// 即失效、类体一层、[local.classes]) 是 D199/D264 一寸寸调出来的, 抄第二份就是等着
/// 漂移。这里给**同一个**走查换一种 sink 模式 (`RefSink::resolve_decltype_only`):
/// 它只往节点上记答案, 一条实例化引用都不推 (见函数尾的 debug_assert)。
///
/// 覆盖面 = 收集器的覆盖面 + 表达式节点自带的类型; **模板体本身不进收集器**
/// (`CppDecl::Template` 无臂), 所以模板体里书写的 decltype 一律保持未折 —— 那里的
/// 操作数多半是依赖名 ([temp.dep.type]), 折它才是猜。未折的节点在身份判定两侧都按
/// 同一份未折形态比 ⇒ 落到「诚实的不匹配」, 绝不是两枚实体名。
fn prefold_decltype_arguments(
    decls: &[CppDecl],
    aliases: &std::rc::Rc<HashMap<String, MangleType>>,
    member_aliases: &std::rc::Rc<HashMap<String, MangleType>>,
    formal_names: &[String],
) {
    let mut sink = RefSink {
        point: InstPoint::default(),
        aliases: aliases.clone(),
        member_aliases: member_aliases.clone(),
        alias_depth: 0,
        // 最外层 = 全局层 (顶层变量按源码次序落进这里, 见 declare_global_for_decltype)
        vars: vec![HashMap::new()],
        local_ty_scopes: vec![Vec::new()],
        local_aliases: vec![HashMap::new()],
        items: Vec::new(),
        resolve_decltype_only: true,
        ambiguous_globals: HashSet::new(),
        formal_names: formal_names.to_vec(),
        // D360: 预折趟既不写也不读这张表 (declare_fn_ret 有 resolve_decltype_only 守卫),
        // 给一枚空的即可 —— 与 `aliases` 不同, 这张表不是每 TU 一份的源事实。
        fn_rets: std::rc::Rc::new(std::cell::RefCell::new(HashMap::new())),
        // D317: 调用类型推断 (`decltype(f(x))` / `decltype(add(c, v))`) 要问函数签名,
        // 而 `TplEnv` 只索引普通 `FreeFn`。这张表只在本趟建、只在本趟读。
        fn_sigs: Some(build_decltype_fn_sigs(decls)),
    };
    // 预折趟不参与 `done` 短路 (那是「别再发一次实例化请求」的判据, 与折叠无关)。
    let no_done: HashSet<String> = HashSet::new();
    for d in decls {
        collect_template_refs_from_decl(d, &no_done, &mut sink);
    }
    debug_assert!(
        sink.items.is_empty(),
        "D317: 预折趟不得产出实例化引用, 实得 {}",
        sink.items.len()
    );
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
    // D440: 走查开始前的保守初值 —— 首个工作表项设置前若发生依赖判定, 与旧行为一致。
    let dep_params_init = dep_params.clone();
    // D195: 别名表在实例化循环外建一次 (它只描述源声明, 不随实例增长)。
    let mut alias_map = HashMap::new();
    collect_scope_typedefs(decls, &mut alias_map);
    let aliases = std::rc::Rc::new(alias_map);
    // D1099: 成员别名表 (键 = `Owner::member`) 取注册表的唯一真源
    // (`TemplateRegistry::member_typedefs`, D235 立的)。它必须与 `aliases` 同一趟
    // 建好 —— 预折趟的实参折叠也要看得见成员别名 (限定写的 `canvas::range_t`
    // 在 `decltype(...)` 实参位上折不出目标, 就成了一枚「从未定义的名字」)。
    let member_aliases = std::rc::Rc::new(reg.member_typedefs.clone());
    // D317: 折叠实参必须先于身份判定, 所以这一步排在循环外、`TplResolver` 建起来
    // 之前 —— 见 [`prefold_decltype_arguments`] 的 WHY。形参名表用来拒绝依赖名。
    {
        let formal_names: Vec<String> = dep_params.iter().cloned().collect();
        prefold_decltype_arguments(decls, &aliases, &member_aliases, &formal_names);
    }
    let mut r = TplResolver {
        reg,
        env: TplEnv::from_decls(decls),
        seen_class: HashSet::new(),
        seen_fn: HashSet::new(),
        cur_class_nested_types: HashSet::new(),
        ctor_demands: Vec::new(),
        ctor_param_demands: Vec::new(),
        member_demands: Vec::new(),
        emitted_member_defs: HashSet::new(),
        deferred_static_member_tpl: false,
        in_deferred_pass: false,
        d618_closed_door: false,
        binop_deduce_cache: HashMap::new(),
        cur_ret_ty: None,
        init_target_tys: HashMap::new(),
        fn_slot: HashMap::new(),
        out: Vec::new(),
        deps: Vec::new(),
        current_out: None,
        pending: Vec::new(),
        caps: Vec::new(),
        rewritten: Vec::with_capacity(decls.len()),
        in_template_body: false,
        body_local_types: Vec::new(),
        minted_body_local_types: HashSet::new(),
        resource_limit: None,
        class_inst_counts: HashMap::new(),
        no_match: None,
        dep_params,
        ctx_dep_params: dep_params_init,
        fn_inst_dep: HashMap::new(),
        point: InstPoint::default(),
        in_class_ctx: false,
        current_is_class: false,
        after: Vec::new(),
        body_derived: false,
        aliases,
        member_aliases,
        // D360: 返回类型表**跨工作表项且跨轮次**共享: 返回类型写在 `usage` 那一枚声明项
        // 上, 使用点却在 `probe` 的体里 (另一枚项), 而实例成员体更晚 —— 后续轮次才抽干。
        // 变异实测: 换成「每项一份」后连 `f1` 这种最普通的形都回红, 所以承重的是跨项
        // 这一半, 不只是跨轮。
        fn_rets: std::rc::Rc::new(std::cell::RefCell::new(HashMap::new())),
        fn_inst_ns: HashMap::new(),
        fn_inst_outer_ns: HashMap::new(),
        fn_lookup_ns: None,
        fn_outer_ns: None,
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
                        class_deps: Vec::new(),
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
        // D321: 资源闸已经落下了 —— 工作表里剩下的项**一律不再展开**。继续走就等于
        // 继续申请实例、继续吃内存, 而这条闸存在的唯一理由就是「先报错, 别爆」
        // (D321 原现场: rc=137 被 OOM killer 杀掉, stderr 一行都没有)。
        if r.resource_limit.is_some() {
            break;
        }
        // D321: 登记「编译器此刻在做什么」。这条工作表正是 D321 失控的地方, 而失控的
        // 表现是进程被杀 / 分配失败, 事后一句 `memory allocation of N bytes failed`
        // 既说不出阶段也说不出构造。每一项刷一次 (每项本来就要克隆整棵 AST, 一次锁 +
        // 一次 512 字节 memcpy 在这里不是成本), 让
        // [`crate::diagnostics::ReportingAllocator`] 的失败现场有名字可报。
        {
            let (kind, nm) = decl_kind_name(&item.decl);
            crate::diagnostics::note_current_work(&format!(
                "instantiating template {} `{}` (工作表项, 顶层槽 {})",
                kind, nm, item.point.top
            ));
        }
        r.in_template_body = item.in_template_body;
        // D440: 依赖判定只看**本走查语境**在作用域内的模板形参名 (见 `ctx_dep_params`)。
        r.ctx_dep_params = r.ctx_dep_params_for(&item.decl);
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
        //
        // D321: 改名把「这是块作用域类型」这一事实从语法上抹掉了 (定义已前置成类成员),
        // 所以局部性必须在这里落账 —— 铸名点与归档点是同一处, 判据只有一份。它后面那条
        // 「实参含体重铸名 ⇒ 只按布局要求这枚实例」的规则见
        // [`TplResolver::minted_body_local_types`]。
        if let CppDecl::Class(cc) = &mut item.decl {
            if is_instance_class_name(&cc.name) {
                r.minted_body_local_types
                    .extend(recreate_instance_block_scope_classes(cc));
            }
        }
        r.pending.clear();
        r.after.clear();
        // 本项自身的实例化点: 项内**任何**使用点 (调用点推导 / 嵌套实例) 都
        // 属于这一层, 命名空间链由下面两个走查器在各自递归里逐段补上。
        r.point = item.point.clone();
        // D(opts-diagnostic): 本项声明的宿主类就是这些实例化请求的**书写点属主**。
        // 裸成员 typedef 名 (`Allocator<value_type>` 里的 `value_type`) 只在这一枚
        // 类体里有解释, 绝不能按裸名去全表找同名别名 (D612/D268/D613)。原始模板体 /
        // 自由函数的 owner 不是实例类名, 归一在那儿一律不动。
        //
        // 整棵 AST 一次归一是必须的: 请求 (`RefItem.args`) 与表达式节点
        // (`CppExpr::TplStaticAccess.args`) 是同一份书写的两个副本, 只归一前者会让
        // `replace_template_types_in_expr` 仍按裸名查实例, 原节点漏到 sema 报
        // `undeclared tpl static access: data_free`。
        let member_alias_owner: Option<String> = match &item.decl {
            CppDecl::Class(c) => Some(c.name.clone()),
            CppDecl::MemberFn { class, .. }
            | CppDecl::Ctor { class, .. }
            | CppDecl::Dtor { class, .. } => Some(class.clone()),
            CppDecl::OperatorFn { class: Some(class), .. } => Some(class.clone()),
            _ => None,
        };
        let (alias_names, alias_targets) = r
            .reg
            .member_typedef_bindings(member_alias_owner.as_deref());
        if !alias_names.is_empty() {
            item.decl = crate::cpp::template::substitute_decl(
                &item.decl,
                &alias_names,
                &alias_targets,
                None,
            );
        }
        // 1) 类模板引用 (内层先于外层, 见 collect_template_refs_from_type 后序);
        // 已入过表的 key 整棵子树跳过, 避免深嵌套类型被反复全量展开
        let mut sink = RefSink {
            point: item.point.clone(),
            aliases: r.aliases.clone(),
            member_aliases: r.member_aliases.clone(),
            alias_depth: 0,
            vars: vec![HashMap::new()],
            local_ty_scopes: vec![Vec::new()],
            local_aliases: vec![HashMap::new()],
            items: Vec::new(),
            // D317: 正常收集这一路只**读**作用域表, 不折 decltype、也不往里记全局名
            // (否则 `lookup_var` 的既有判据会被全局层改动, 引出新的完整性使用点)。
            resolve_decltype_only: false,
            ambiguous_globals: HashSet::new(),
            formal_names: Vec::new(),
            fn_rets: r.fn_rets.clone(),
            fn_sigs: None,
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
                refs.push(RefItem::new(&name, &args, item.point.clone()));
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
        for item in refs {
            // D195: 延迟位置补发的「嵌套 template-id 实参」请求只在**安全**时兑现。
            // 带基类子句的模板 (`wide_int_ref_storage : wi::storage_ref`) 在这一格
            // 实例化会落位到基类定义之前, 撞 `base class 'storage_ref' is incomplete`;
            // 它本就该等真正的完整性使用点, 与 D195 同口径。无基类的存储模板
            // (`widest_int_storage<131072>`) 可以在这里补上, 否则外层实例永远等不到。
            if item.deferred_nested
                && matches!(
                    r.reg.find(&item.name).map(|t| &t.decl),
                    Some(CppDecl::Class(c)) if !c.bases.is_empty()
                )
            {
                continue;
            }
            r.point = item.point;
            // D(opts-diagnostic): 请求发出前把裸成员 typedef 实参按书写点属主折成
            // 终态。折不动就原样交回, 既有路径逐字不变。
            let args = r
                .reg
                .fold_member_typedef_args(member_alias_owner.as_deref(), &item.args)
                .unwrap_or_else(|| item.args.clone());
            if item.links.is_empty() {
                r.instantiate_class_ref(&item.name, &args);
            } else {
                r.instantiate_static_access_chain(&item.name, &args, &item.links);
            }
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
            // D451: 基类子句里所有**书写形态**的名字都交给注册表问一次「这是不是某枚实例
            // 的嵌套类」。为什么不能只问 `template_args == None` 那一支: 实测
            // `gcc/genattr.cc` 的 `default_hash_traits<…>::base` —— 源码写的是
            // `: public default_hash_traits<typename X::hash_entry>` 这种 template-id,
            // 摊平后 `b.name` 已是嵌套实例名而 `b.template_args` **仍是 Some**, 于是
            // 只补 None 支等于没补 (`instance_class_name` 对一枚不是 template 的裸名
            // 返回 None ⇒ 整条基类边原地消失, 顺序照旧 `emit#138 派生 / emit#142 包围`)。
            let mut nested_base_names: Vec<String> = Vec::new();
            if let CppDecl::Class(c) = &item.decl {
                for b in &c.bases {
                    nested_base_names.push(b.name.clone());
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
            // D451: 上面 `None` 支收下的那些基类名在这里落账 —— 同一条边、同一个两分支
            // (实例项挂依赖边, 原生项记落位上界), 只是来路是基类子句而不是实参表。
            r.note_nested_owner_deps(item.out_index, &nested_base_names, item.point.top);
        }
        // 2) 函数模板调用 (显式实参 + 隐式推导), 就地改写被调名
        r.point = item.point.clone();
        // D288: 每一项的走查都从**顶层**开始, 上一项留下的完整类上下文位必须清零,
        // 否则顶层声明里的调用会被误判成类体内的调用而延后落位。
        r.in_class_ctx = false;
        r.decl(&mut item.decl);
        if let Some(i) = item.out_index {
            if dbg_deps() && !r.pending.is_empty() {
                for &p in &r.pending {
                    let (ck, cn) = decl_kind_name(&r.out[i].2);
                    let (k, nm) = decl_kind_name(&r.out[p].2);
                    eprintln!("[tpl] dep-add append cur=#{} {} {} -> #{} {} {}", i, ck, cn, p, k, nm);
                }
            }
            r.deps[i].append(&mut r.pending);
            // D307: 反向边 —— 体里请求到的那枚实例**依赖包围类** (它的模板实参可能
            // 正是这个类的嵌套实体 / 成员别名), 所以包围类必须先发射。
            for j in std::mem::take(&mut r.after) {
                if j != i && !r.deps[j].contains(&i) {
                    if dbg_deps() {
                        let (ck, cn) = decl_kind_name(&r.out[j].2);
                        let (k, nm) = decl_kind_name(&r.out[i].2);
                        eprintln!("[tpl] dep-add after cur=#{} {} {} -> #{} {} {}", j, ck, cn, i, k, nm);
                    }
                    r.deps[j].push(i);
                }
            }
            r.out[i].2 = item.decl;
        } else {
            r.rewritten.push(item.decl);
        }
    }
    r.current_out = None;
    // D321: 实例化深度撞闸 = 硬错误, 消息里带**那枚失控的实例名**。这条排在 `no_match`
    // 之前: 两者都成立时, 「编译器自己不收口」比「某个调用点没候选」更接近真正的原因,
    // 而且前者已经让工作表停摆, 后者的结论不再可靠。
    if let Some(msg) = r.resource_limit.take() {
        return Err(NativeError::Internal(msg));
    }
    // M51: 全部候选被剔除的调用点 = 硬错误 (不能像以前那样静默漏过).
    if let Some(msg) = r.no_match.take() {
        return Err(NativeError::Unsupported(msg));
    }
    // G12/M52: 参数包摊平失败 = 硬错误. 它不能伪装成"候选集为空 (SFINAE)",
    // 也不能默默丢掉实例 (那会在下游变成莫名的未定义符号).
    if let Some(msg) = r.reg.pack_expand_error.take() {
        return Err(NativeError::Unsupported(format!("parameter pack expansion failed: {msg}")));
    }
    // D413: 构造模板的特化要**排在所有实例类产出之后**再落位。使用点走在实例类生成
    // 之前（实测 `__dcc_template_generic_storage` 在 `main` 的体之后才 emit），当场查
    // 候选表必然是空的；这一趟把走查期间攒下的需求结算掉。
    r.apply_ctor_demands();
    // D426: 成员函数模板调用与构造需求**互相派生** (成员体里 `S s (x)` ⇒ 构造需求;
    // 构造体里 `s.f (x)` ⇒ 成员需求), 两条结算交替跑到都空为止。同一道纪律: 必须
    // 晚于全部实例类产出, 否则 `T<int> t; t.f (4)` 那一形无处注入。
    while !r.ctor_demands.is_empty()
        || !r.ctor_param_demands.is_empty()
        || !r.member_demands.is_empty()
    {
        r.apply_member_demands();
        r.apply_ctor_demands();
        if r.resource_limit.is_some() {
            break;
        }
    }
    // 同一道闸在结算构造需求时落下也要**如实报**。理由与工作表那一条相同 (见上面
    // `resource_limit` 那段注释): 撞闸之后 `no_match` 的结论不再可靠, 而漏掉的特化在
    // 下游是一枚未定义符号 (🔴), 所以报错必须停在闸上。
    if let Some(msg) = r.resource_limit.take() {
        return Err(NativeError::Internal(msg));
    }
    // D204: 最后才补判那些「走查时基类实例还没成体」的限定成员模板调用 ——
    // 必须排在全部需求结算之后 (候选表此刻才完整), 又必须早于 `finalize_out`。
    r.apply_deferred_static_member_tpl();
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
    /// 非模板自由函数名 -> 各重载的**源书写形参类型表** (未折别名)。
    ///
    /// D374: 实参交进**类形参** (`mode_for_size (poly_uint64, …)` 收一个
    /// `unsigned int`) 在 C++ 里走转换构造 ([over.match.ctor]/2)。若那枚构造是
    /// **构造模板**的特化, 实体必须由 native 提前代出来 —— sema 的
    /// `select_converting_ctor` 只看得见类体里已登记的构造符号。这里登记签名,
    /// 供 [`TplResolver::request_call_arg_ctor_conversions`] 判「这个实参位是不是
    /// 类目标」。同一实体的多条声明 (原型 + 定义) 去重后只留一份。
    fn_params: HashMap<String, Vec<Vec<MangleType>>>,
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
    /// D469: 类名 -> 该类**各枚构造的形参类型表** (一条构造 = 一行, 与
    /// [`TplEnv::fn_params`] 同一口径: 未折别名的源书写形参, 同一实体多条声明去重)。
    ///
    /// 为什么需要这一张表：[dcl.init]/16 + [dcl.init.ref]/5.2.2 说「实参交进类目标」是
    /// **两步** —— 先按目标类的构造把源转成那一枚**形参类**的对象/临时量, 再谈绑定。
    /// native 的构造需求通道从前只问第一步（「用这组实参造 `host`」）, 第一步无候选就
    /// 静默（实测 `[tpl] ctorskip host=__dcc_template_outer_inner args=[Int] cands=0`），
    /// 于是形参类那枚**成员模板构造**永不被特化, sema 端那条正确的问句只能看到一张空表：
    /// `[sema-trace] conv-ctor-ask dst='inner' src='int' … table=0` ⇒
    /// `invalid initialization of reference of type 'const inner &' from expression of type 'int'`
    /// （`gcc/wide-int.h:1139` `template <typename T> wide_int_ref_storage (const T &)`；
    /// 减形与三件对照都在台账 `D469`）。查询侧只需要**形参的类型**，不需要候选决议 ——
    /// 决议仍由 sema 那一处唯一真源做，这张表不参与选谁。
    class_ctor_params: HashMap<String, Vec<Vec<MangleType>>>,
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
    /// D618 [temp.arg.explicit]/3: 类名 -> 该类类体里**非模板**成员函数
    /// (裸 `CppDecl::MemberFn`) 的名字集合。
    ///
    /// WHY 必须有这一张: 被调名写成 template-id (`s.f<int> (4)`) 时, 非模板的同名成员
    /// **不是候选**。本站的请求点交不出这一位 —— 物化出来的特化与那枚非模板成员在 sema
    /// 那里同名同键, 由 sema 自己的决议挑, 实测挑的是非模板那一支
    /// (`struct S { int f (int); template <class T> int f (T); }` 的
    /// `s.f (4) / s.f<int> (4) / s.f<short> (4)`: g++ `4 5 5` / dcc `4 4 4` ⇒
    /// **静默错值**, 界外红线 `D622`)。交不出就关门: 命中这张表的成员名, 显式实参那一路
    /// **不登记、不重写**, 让调用点如实落硬错 (修前那一形本来就是硬错, 关门不新增红线)。
    ///
    /// 与 [`Self::class_member_names`] 同一**并集**姿势 (短类名跨作用域共用一键): 这里的
    /// 偏向是「宁多勿漏」—— 多关一格是假拒, 少关一格是静默错值。
    class_plain_mfns: HashMap<String, HashSet<String>>,
    /// D1063: 类名 -> **非模板**成员函数名 -> 各重载的源书写形参类型表。
    ///
    /// D618 关门按「名字」判非模板同名成员在场, 但 D622 那枚静默错值只在
    /// **注入的特化与该非模板同签名**时才发生 (`s.f<int>(4)` 撞 `f(int)`)。
    /// 显式实参调用若注入的特化签名与所有非模板同名重载都不同 (如
    /// `pp_token_list::push_back<pp_token_text>(label_text&&)` 撞
    /// `push_back(unique_ptr<pp_token>)`), sema 靠实参就能选中特化那一支,
    /// 不该被关门挡成 `unsupported expression kind`。这张表只量「形参类型」,
    /// 名字判定仍归 `class_plain_mfns` 那一座, 不改变关门的默认保守方向。
    class_plain_mfn_params: HashMap<String, HashMap<String, Vec<Vec<MangleType>>>>,
    /// D391: 枚举量名 -> 其类型 (`Class(枚举名)`), 供实参类型推导。
    ///
    /// 枚举量在表达式里是 `Ident` / `QualifiedAccess`, 它的类型在**模板推导通道**里
    /// 原先无处可查 —— `n::f(4, n::A)` 的 `A` 推不出类型 ⇒ 整个调用点不做隐式
    /// 实例化 ⇒ 裸模板名留给 sema ⇒ `'f' not found in qualified name`。键同时登记
    /// **裸名**与**限定名** (`n::A`): 前者服务声明作用域内的直接使用, 后者服务
    /// namespace 外的限定写法。同名不同枚举的裸名冲突置 `None` (推不出 ⇒ 保守
    /// 不实例化), 绝不按声明顺序猜一个。
    enum_consts: HashMap<String, Option<MangleType>>,
    /// D376: 本 TU 全部具名 namespace 的完整路径 (`""` 全局不登记)。
    ///
    /// 函数模板实例体落在使用点 (顶层), 体内未限定名的词法起点却是模板**定义处**。
    /// 把裸名改写成限定名之前必须先确认「前缀确实是命名空间」—— 只按 `::` 切分
    /// 实例类名 (`__dcc_template_wi_int_traits_…`) 会切出并不存在的词法层。
    namespaces: HashSet<String>,
    /// D376: 命名空间里的**类型名**完整拼写 (类 / 枚举 / typedef / 嵌套类)。
    ///
    /// 服务 `QualifiedAccess` 首段的补前缀: 实例体里写 `S::v` 而 `S` 是
    /// `ns::S` 时, sema 的限定链从全局作用域起查, 首段 `S` 找不到
    /// (`'S' not found in qualified name`)。只有这里确认过 `ns::S` 存在才加前缀,
    /// 全局同名类不会被误改写。
    ns_types: HashSet<String>,
    /// D374: 本 TU 枚举**类型**名 (裸名与 `ns::名` 两种写法).
    ///
    /// `MangleType::Class` 把普通类与枚举装成一个变体, 运算符模板改写只看类型变体
    /// 时会把枚举比较也当成类操作数 —— 实测 `wi::overflow_type` / `signop` /
    /// `machine_mode` 的 `==`/`!=` 因此被改写成全局 `operator==`/`operator!=`
    /// 模板实例, 实例体里又牵出 `wi::ne_p` → `wi::eq_p` → `get_binary_precision`
    /// 一整条与源码无关的实例链 (`gencheck.cc` 首错)。枚举在 [over.match.oper] 里
    /// 的候选集与类不同, 必须能分开。
    enum_types: HashSet<String>,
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
    /// D1077 [dcl.type.cv]/1: 作用域栈里每个名字**对象自身**是否 `const`。
    ///
    /// 与 [`Self::scopes`] 同步 push/pop (层数恒等), 只记「这个对象是不是 const」这一位。
    ///
    /// 为什么单开一张表而不是把 cv 塞进 [`MangleType`]: 类型层的 cv 是**类型身份**
    /// ([temp.arg.type]/4), 而这里描述的是**某一个对象**的 cv —— 塞进类型会让
    /// `type_key` 变成 `q_c_int` 之类的形状, 连带改写推导阶段的比较键, 把
    /// 「问对象的 cv」变成「改写类型的身份」。两张表各答一问, 互不污染。
    scope_const: Vec<HashMap<String, bool>>,
    /// D1077 [dcl.type.cv]/1 + [class.mem]: 类名 -> 数据成员名 -> 该成员对象自身
    /// 是否 `const` (`None` = 同短名的两个类在这一位上冲突, 判不出)。
    ///
    /// 「并集姿势」在 cv 这一位上**不适用**: `class_fields` 那种「宁多勿漏」的并集会把
    /// 一个类的 const 成员摊到同短名的另一个类身上 (静默选错重载的方向)。所以这一张
    /// 表在同名冲突时置 `None` (判不出 ⇒ 保守弃答), 与 [`Self::class_typedefs`] 的
    /// 冲突处置同一口径。
    class_field_const: HashMap<String, HashMap<String, Option<bool>>>,
    /// D1079 [temp.type]/1: **实例键 → 实例类名**。
    ///
    /// 实例类名由**登记端**决定 (注册表把实参表折成规范形态后铸名, 见 D204 的
    /// `canonical_type_arg_name`: 裸类名实参归一到它唯一的命名空间限定名),
    /// 而**查找端**手里的实参表往往还是**书写形态** (裸名 `style` vs 限定名
    /// `text_art::style`) —— 同一个类型因此铸出两枚实例名, 成员查找整条链断在
    /// 「类表里没有这一枚」。
    ///
    /// 这张表把登记端的决定**记下来**给查找端用: 键用书写形态的实例键
    /// (`std::vector<style>`), 值是登记端铸出的实例类名
    /// (`__dcc_template_std_vector_text_art_style`)。查找端先按书写形态算一遍
    /// (命中就用), 没命中再查这张表 (命中就用登记端那一枚)。
    ///
    /// 实测 GCC `gcc/text-art/style.cc:289`:
    /// `std::find (m_styles.begin (), m_styles.end (), s)` ——
    /// `m_styles` 是 `std::vector<text_art::style>`, 成员查找算出
    /// `__dcc_template_std_vector_style` (裸名), 而登记端铸的是
    /// `__dcc_template_std_vector_text_art_style` ⇒ `begin()` 查不到 ⇒ 下标推不出
    /// 元素类型 ⇒ `std::find` 的实参推导失败 ⇒ `'find' not found in qualified name`。
    inst_owner: HashMap<String, String>,
    /// D1077 [class.mem]/5 + [expr.ref]: 当前成员函数是不是 `const` 成员函数 ——
    /// 也就是 `*this` 的 cv。数据成员按名访问时, 对象的 cv = 「该成员自己的 cv」
    /// 与「`*this` 的 cv」的并 ([class.mem]/6: const 成员函数里 `*this` 是 const 左值)。
    cur_fn_is_const: bool,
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
    // D618: 本类**非模板**成员函数的名字 (关门那一问的真源, 见 `TplEnv::class_plain_mfns`)。
    let mut plain_mfns: HashSet<String> = HashSet::new();
    // D1063: 与名字同一处顺手留下形参类型表, 供签名判定 (见 `TplEnv::class_plain_mfn_params`)。
    let mut plain_mfn_params: HashMap<String, Vec<Vec<MangleType>>> = HashMap::new();
    // D114: 本类类体引入的成员别名名 -> 目标类型 (依赖判定与解析的共同真源, 见
    // `TplEnv::class_typedefs`)。
    let mut tds: HashMap<String, MangleType> = HashMap::new();
    // D1077: 本类数据成员对象自身的 cv (见 `TplEnv::class_field_const`)。
    let mut field_consts: HashMap<String, Option<bool>> = HashMap::new();
    // D469: 本类各枚构造的形参类型表 (见 `TplEnv::class_ctor_params`)。
    let mut ctors: Vec<Vec<MangleType>> = Vec::new();
    let push_ctor = |params: &[(String, MangleType)], ctors: &mut Vec<Vec<MangleType>>| {
        let sig: Vec<MangleType> = params.iter().map(|(_, t)| t.clone()).collect();
        if !ctors.contains(&sig) {
            ctors.push(sig);
        }
    };
    for m in &c.members {
        match m {
            // D203: 实例类的成员类型必须过一遍 `replace_template_type` —— 它顺带把
            // 「省略默认尾部实参」的特化 (`hash_map<const void*, mem_usage_pair<T>>` 漏写
            // 默认 `Tr=int`) 归一成与 `instantiate_class_ref` 登记一致的**全量实参**实例名。
            // 否则 `class_owner_of` 从成员指针剥出属主名时拿到的是 2 实参写法
            // (`hash_map_p_c_void_t_mem_usage_pair_int`), 与实例化登记的全名
            // (`..._int_int`) 对不上 ⇒ 成员查找断链 (`member 'getp' not found` /
            // `invalid use of incomplete type '__dcc_template_hash_map_...'`),
            // GCC `mem-stats.h` 的 `mem_alloc_description<T>` 用 `hash_map` 作成员正是这条。
            // 模板类 (reg=None) 形参仍依赖、不可归一, 原样留着, 由真正实例化时的那次
            // `index_class(Some(reg))` 折。
            CppDecl::MemberVar {
                name,
                ty,
                is_const,
                ..
            } => {
                let ty = match reg {
                    Some(r) => replace_template_type(ty, r),
                    None => ty.clone(),
                };
                fields.insert(name.clone(), ty);
                // D1077 [dcl.type.cv]/1: 数据成员对象自身的 cv —— 成员按名访问时
                // 「这个对象是不是 const」要问它 (成员运算符的 const/非 const 两版
                // 靠这一位筛, 见 [`object_is_const`])。
                //
                // 冲突处置: 同短名的两个类在这一位上不一致 ⇒ 置 `None` (判不出),
                // **不**取「任一为 const 即 const」那种并集 —— 那是把一个类的 const
                // 摊到另一个类身上 (静默选错重载的方向)。
                let slot = field_consts.entry(name.clone()).or_insert_with(|| Some(false));
                match slot {
                    Some(prev) if *prev != *is_const => *slot = None,
                    Some(_) => {}
                    None => {}
                }
            },
            CppDecl::MemberFn { name, ret, params, is_const, .. } => {
                let ret = match reg {
                    Some(r) => replace_template_type(ret, r),
                    None => ret.clone(),
                };
                // D1106: 推导通道的 `class_mfns` 按成员函数名单值记账, 表达不了 cv
                // 重载。替身头里成对的 `T* begin()` / `const T* begin() const` 是
                // 「非 const 在前、const 在后」, 旧实现让后写的 const 版覆盖掉非
                // const 版 ⇒ `std::sort(v.begin(), v.end())` 的 `It` 被推成
                // `const T*`, 想把 `*j` 当左值写时报 `assignment of read-only
                // location` (ruler/style 实测)。这里让**非 const 版胜出**: 推导
                // 通道本就不问对象 cv, 非 const 对象才是绝大多数调用点的形状;
                // 真正的 cv 重载仍由 sema 的 `refine_method_overload` 按
                // `expr_is_const_object` 逐调用点选, 不受这张单值表影响。
                if !*is_const || !mfns.contains_key(name.as_str()) {
                    mfns.insert(name.clone(), ret);
                }
                plain_mfns.insert(name.clone());
                // D1063: 形参类型也按并集收下 (同一短名类共键, 与 plain_mfns 同姿势);
                // 实参来自 `reg` 代入时按同一份 `replace_template_type` 折, 保持与注入
                // 特化的签名可逐位比较。
                let ps: Vec<MangleType> = params
                    .iter()
                    .map(|(_, t)| match reg {
                        Some(r) => replace_template_type(t, r),
                        None => t.clone(),
                    })
                    .collect();
                let sigs = plain_mfn_params.entry(name.clone()).or_default();
                if !sigs.contains(&ps) {
                    sigs.push(ps);
                }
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
                    // D469: 写在类体内的构造函数模板 (`template<typename T> C(const T&)`)
                    // 与类模板自带的那枚一元构造同表登记 —— 需求通道要问的就是这两类形参。
                    CppDecl::Ctor { params, .. } => push_ctor(params, &mut ctors),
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
            // D469: 构造函数模板 (`template<..> C(const T&)`) 与**类模板自带**的一元构造
            // (`outer(const T&)`，代入后形参是另一枚类) 都只留下形参类型这一件事 ——
            // 需求通道拿它往下问一层 (见 `TplResolver::demand_ctors_of_param_classes`)。
            CppDecl::Ctor { params, .. } => push_ctor(params, &mut ctors),
            // 具名匿名聚合成员 (`union { char *string; ... } u;`): sema 把它折成
            // 合成类 + 该类对象 (见 `build_class_member` 的 AnonAggr 臂), 推导通道
            // 此前整条跳过这一形态 —— `field_of(token, "u")` 直接落空, 于是
            // `tok->u.string` 推不出类型, `make_unique<string>(tok->u.string)` 的
            // 形参推导失败并误报 `string::string()` 无匹配。这里登记其成员, 再把
            // `u` 作为该类的对象字段挂到宿主类上。合成类名带宿主短名: sema 的
            // `__dcc_anon_aggr_{name}` 在「多个类都有名为 `u` 的匿名 union」时
            // 互相覆盖 (实测 `token::u` 被 `wide_int_storage::u` 及其模板实例
            // 连写三遍 ⇒ `string` 成员丢失), 属主限定后各归各位。
            CppDecl::AnonAggr {
                name, members, ..
            } => {
                let synthetic = crate::cpp::parser::ClassDecl {
                    name: format!("__dcc_anon_aggr_{}_{}", c.name, name),
                    align: Vec::new(),
                    is_struct: true,
                    is_union: false,
                    bases: Vec::new(),
                    members: members.clone(),
                    member_access: Vec::new(),
                };
                index_class(env, &synthetic, reg);
                fields.insert(name.clone(), MangleType::Class(synthetic.name.clone()));
                field_consts.entry(name.clone()).or_insert(Some(false));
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
        if let CppDecl::Typedef { name, target, .. } = m {
            // 同类体内同名别名重复引入 (含嵌套类递归 index 后的并集) 按「后写覆盖」即可:
            // 真正的**跨作用域**冲突在下方并集处统一置 None。
            // D203: 实例类的别名目标同样要过 `replace_template_type` 归一 —— 否则
            // `reverse_mem_map_t = hash_map<const void*, mem_usage_pair<T>>` 留在 2 实参
            // `Template` 形态, sema 解析 `reverse_mem_map_t` 时拿回 2 实参写法, 按源码拼写
            // `hash_map<void*, …>` 去查符号撞 `unknown type name` (GCC `vec.cc` 的
            // `mem_alloc_description<vec_usage>` 正是这条)。模板类 reg=None 时形参仍依赖, 原样留着。
            let target = match reg {
                Some(r) => replace_template_type(target, r),
                None => target.clone(),
            };
            tds.insert(name.clone(), target);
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
    // D1077: 成员对象的 cv 与 `class_fields` 同层同键, 但**冲突即判不出** (不并集):
    // 同短名的两个类在这一位上不一致时置 `None`, 由查询侧保守弃答。
    {
        let dst = env.class_field_const.entry(c.name.clone()).or_default();
        for (name, cst) in field_consts {
            match dst.get(&name) {
                Some(prev) if *prev != cst => {
                    dst.insert(name, None);
                },
                Some(_) => {},
                None => {
                    dst.insert(name, cst);
                },
            }
        }
    }
    // D618: 非模板成员函数名按**并集**入表 (同短名类共用一键; 见 `TplEnv::class_plain_mfns`
    // 的「宁多勿漏」偏向)。
    env.class_plain_mfns
        .entry(c.name.clone())
        .or_default()
        .extend(plain_mfns);
    // D1063: 形参表与名字同一并集姿势入表 (同短名类签名各自留一份, 判定时只要
    // 注入特化与其中任一同签名就仍关门)。
    {
        let dst = env
            .class_plain_mfn_params
            .entry(c.name.clone())
            .or_default();
        for (name, sigs) in plain_mfn_params {
            dst.entry(name).or_default().extend(sigs);
        }
    }
    // D295: 与 `class_mfns` 同一层、同一按类建键的口径。短名局限 (D107 记过) 在这里
    // 是**安全方向**的: 两个同短名类给出不同返回类型时, 查询侧的「全等才取」判据会
    // 直接放弃 (宁可不推), 不会挑一边 = 静默错类型。
    env.class_ops.insert(c.name.clone(), ops);
    // D469: 与 `class_member_names` 同一**并集**姿势 (短类名跨作用域共用一键): 覆盖会把
    // 先写那一份的形参表整段擦掉 ⇒ 少问一层 ⇒ 墙以硬拒重现；并集只会**多问**，而多问的
    // 那一步只在「本类构造候选为空」时才发，且发出去的需求仍要 `deduce_for_ctor` 认得
    // 候选才物化 ⇒ 不选谁、不改写调用点，**不可能是静默错值**那一侧。
    let ctor_slot = env.class_ctor_params.entry(c.name.clone()).or_default();
    for sig in ctors {
        if !ctor_slot.contains(&sig) {
            ctor_slot.push(sig);
        }
    }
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
            CppDecl::Typedef { name, target, .. } => {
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
        MangleType::Pointer { to, .. }
        // D311: 依赖性下钻与引用种类无关 (`T&&` 里的 `T` 一样是依赖的)。
        | MangleType::Reference { to, .. }
        | MangleType::RvalueReference { to, .. } => {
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
        // D317: 顶层 cv 不改变依赖名判定。
        MangleType::Qualified { to, .. } => mentions_dep_param(dep_params, to),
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
        // 具名匿名聚合成员向宿主类作用域引入的就是它的实例名 (`u`), 略过会让
        // 宿主类体内非限定访问 `u.string` 跨过 D107 守卫被自由模板劫持。
        CppDecl::AnonAggr { name, .. } => Some(name.clone()),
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
fn class_owner_of(t: &MangleType, env: &TplEnv) -> Option<String> {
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
        },
        MangleType::Template { name, args } => {
            let owner = instantiated_class_name(name, args);
            // D1079 [temp.type]/1: 实例类名是**登记端**按规范实参表铸出来的, 而这里
            // 手上的实参表还是**书写形态** —— 同一个类型的两种书写铸出两枚实例名。
            // 先按书写形态算的那一枚若在类表里, 就用它; 不在则问登记端记下的那一枚
            // (`TplEnv::inst_owner`)。
            if env.class_mfns.contains_key(&owner) || env.class_fields.contains_key(&owner) {
                return Some(owner);
            }
            let raw_key = TemplateRegistry::key_for(name, args);
            env.inst_owner.get(&raw_key).cloned().or(Some(owner))
        },
        _ => None,
    }
}

impl TplEnv {
    fn from_decls(decls: &[CppDecl]) -> Self {
        let mut env = TplEnv {
            globals: HashMap::new(),
            plain_fns: HashSet::new(),
            fn_params: HashMap::new(),
            fn_ret: HashMap::new(),
            class_fields: HashMap::new(),
            class_typedefs: HashMap::new(),
            typedefs: HashMap::new(),
            alias_names: HashSet::new(),
            class_mfns: HashMap::new(),
            class_plain_mfns: HashMap::new(),
            class_plain_mfn_params: HashMap::new(),
            class_ops: HashMap::new(),
            class_ctor_params: HashMap::new(),
            class_member_names: HashMap::new(),
            class_bases: HashMap::new(),
            enum_consts: HashMap::new(),
            enum_types: HashSet::new(),
            namespaces: HashSet::new(),
            ns_types: HashSet::new(),
            scopes: Vec::new(),
            scope_const: Vec::new(),
            class_field_const: HashMap::new(),
            inst_owner: HashMap::new(),
            cur_fn_is_const: false,
            class: None,
        };
        for d in decls {
            env.seed(d);
        }
        env
    }

    fn seed(&mut self, d: &CppDecl) {
        self.seed_in(d, "");
    }

    /// 收录一个声明里的名字/类型 (不进入模板体: 模板体里的类型还是形参)。
    /// `ns` = 当前命名空间路径 (`""` = 全局), 只供 D391 的枚举量登记用。
    fn seed_in(&mut self, d: &CppDecl, ns: &str) {
        match d {
            // D391: 枚举量登记 (见 [`Self::enum_consts`])。
            CppDecl::Enum {
                name, variants, ..
            } => {
                // D374: 枚举**类型**单独登记 —— 枚举操作数不参与用户运算符模板
                // 候选 ([over.match.oper]/3.3 的模板对枚举在 gcc 头里全走
                // `binary_traits<T1,T2>` 的 SFINAE 落选, 见 `wi::overflow_type`
                // 一族); 只有真类类型才需问运算符模板.
                self.enum_types.insert(name.clone());
                if !ns.is_empty() {
                    self.enum_types.insert(format!("{}::{}", ns, name));
                    self.ns_types.insert(format!("{}::{}", ns, name));
                }
                let ty = MangleType::Class(name.clone());
                for (v, _) in variants {
                    let slot = self
                        .enum_consts
                        .entry(v.clone())
                        .or_insert_with(|| Some(ty.clone()));
                    if slot.as_ref() != Some(&ty) {
                        *slot = None;
                    }
                    if !ns.is_empty() {
                        self.enum_consts
                            .insert(format!("{}::{}", ns, v), Some(ty.clone()));
                    }
                }
            },
            CppDecl::GlobalVar { name, ty, .. } => {
                self.globals.insert(name.clone(), ty.clone());
                // D376: 实例体的未限定名按**定义处**的命名空间查找, 而实例体本身
                // 落在顶层 —— 带命名空间的书写键是那条改写唯一的真源。
                if !ns.is_empty() {
                    self.globals.insert(format!("{}::{}", ns, name), ty.clone());
                }
            },
            // 顶层具名匿名聚合 (`union { ... } u;`) 与类内同形: sema 折成合成类 +
            // 全局对象, 推导通道必须同样登记两级, 否则 `u.member` 进模板实参时
            // 对象表达式就推不出类型。合成类名带命名空间前缀, 与类内那张表的
            // 属主限定同因 (同名匿名聚合互相覆盖)。
            CppDecl::AnonAggr {
                name, members, ..
            } => {
                let synthetic = crate::cpp::parser::ClassDecl {
                    name: format!("__dcc_anon_aggr_top_{}_{}", ns, name),
                    align: Vec::new(),
                    is_struct: true,
                    is_union: false,
                    bases: Vec::new(),
                    members: members.clone(),
                    member_access: Vec::new(),
                };
                index_class(self, &synthetic, None);
                let ty = MangleType::Class(synthetic.name);
                self.globals.insert(name.clone(), ty.clone());
                if !ns.is_empty() {
                    self.globals.insert(format!("{}::{}", ns, name), ty);
                }
            },
            CppDecl::FreeFn {
                name, ret, params, ..
            } => {
                self.plain_fns.insert(name.clone());
                self.fn_ret.insert(name.clone(), ret.clone());
                // D374: 同一实体 (原型 + 定义) 的两条声明形参表相同, 去重后只留
                // 一份 —— `request_call_arg_ctor_conversions` 的「唯一签名」判据
                // 不能被重声明骗成「两个候选」。带命名空间的书写键也登记一份,
                // 限定调用 (`ns::f(x)`) 才查得到。
                let sig: Vec<MangleType> = params.iter().map(|(_, t)| t.clone()).collect();
                let mut keys = vec![name.clone()];
                if !ns.is_empty() {
                    let q = format!("{}::{}", ns, name);
                    // D376: 同一事实的**值**一侧也要有: 实例体里的未限定调用
                    // `plain ()` 在顶层 sema 只能看到全局符号表。
                    self.plain_fns.insert(q.clone());
                    keys.push(q);
                }
                for key in keys {
                    let entry = self.fn_params.entry(key).or_default();
                    if !entry.contains(&sig) {
                        entry.push(sig.clone());
                    }
                }
            },
            // D374: 非模板运算符在符号表里, sema 的运算符决议自己看得见 —— 登记它
            // 让 BinOp 前置改写**不抢**这类调用点 (非模板优先, [over.match.best])。
            CppDecl::OperatorFn { class: None, op, .. } => {
                self.plain_fns
                    .insert(format!("operator{}", op.identity_suffix()));
            },
            CppDecl::Class(c) => {
                // seed 侧只有 `TplEnv`, 没有注册表: 此刻根本还没有实例, 成员别名链
                // 也无从折 (`resolve_type_chain` 按实例键查)。传 `None` = 运算符返回
                // 类型原样登记, 由真正实例化时那次 `index_class` 折。
                index_class(self, c, None);
                if !ns.is_empty() {
                    self.ns_types.insert(format!("{}::{}", ns, c.name));
                }
                self.seed_nested_ns_types(c, ns);
            },
            // D285: 别名目标必须进表 (判据与实测后果见 `TplEnv::typedefs`)。
            CppDecl::Typedef { name, target, .. } => {
                self.typedefs.insert(name.clone(), target.clone());
                if !ns.is_empty() {
                    self.typedefs.insert(format!("{}::{}", ns, name), target.clone());
                    self.ns_types.insert(format!("{}::{}", ns, name));
                }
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
                    if !ns.is_empty() {
                        self.ns_types.insert(format!("{}::{}", ns, c.name));
                    }
                    self.seed_nested_ns_types(c, ns);
                }
            },
            CppDecl::Namespace { name, body } | CppDecl::InlineNamespace { name, body } => {
                let inner_ns = match name {
                    Some(n) if ns.is_empty() => n.clone(),
                    Some(n) => format!("{}::{}", ns, n),
                    None => ns.to_string(),
                };
                if !inner_ns.is_empty() {
                    self.namespaces.insert(inner_ns.clone());
                }
                for inner in body {
                    self.seed_in(inner, &inner_ns);
                }
            },
            // D168: `extern "C"` / `extern "C++"` 块与 Namespace 同路下降 (libstdc++
            // 整份包头在块内; 与 collect_templates / filter_template_decls 的
            // `RawExternC` 臂同源同形)。
            CppDecl::RawExternC(_text, inner) => {
                for d in inner {
                    self.seed_in(d, ns);
                }
            },
            _ => {},
        }
    }

    /// D376: 嵌套类 (含类内类模板) 的完整拼写登记进 [`Self::ns_types`]。
    ///
    /// 只登**类型名**, 不碰 `class_fields` 等按短名建键的表 —— 那张表的短名并集
    /// posture (见 D107) 不为限定链服务。
    fn seed_nested_ns_types(&mut self, c: &crate::cpp::parser::ClassDecl, outer: &str) {
        let here = if outer.is_empty() {
            c.name.clone()
        } else {
            format!("{}::{}", outer, c.name)
        };
        if !outer.is_empty() {
            self.ns_types.insert(here.clone());
        }
        for m in &c.members {
            match m {
                CppDecl::Class(inner) => self.seed_nested_ns_types(inner, &here),
                CppDecl::Template { decl, .. } => {
                    if let CppDecl::Class(inner) = &**decl {
                        self.seed_nested_ns_types(inner, &here);
                    }
                },
                _ => {},
            }
        }
    }

    /// D285 [dcl.typedef]/1: 把一个**书写形态**折成它真正的类型 (沿 TU 作用域的
    /// typedef 链, 深度上界 `ALIAS_RESOLVE_DEPTH`; 环 / 超长链 / 不是别名 → 原样返回,
    /// 即「推不出」, 绝不猜)。
    ///
    /// 只在「这个名字在类表里没有键」时折叠: 合法程序里同一个名字不可能既是类名又是
    /// 别名, 而登记顺序可能让它看起来两者皆是 —— 类那一侧是更安全的键 (折错就是拿
    /// 别的类的成员去配, 那是静默错值那一类)。
    /// D1102: `qual::member` 的**类成员 typedef** 目标。
    ///
    /// 判据与 D1099 的收集支 (`collect_template_refs_from_type` 的 `Class` 臂)
    /// **逐字同一把尺**: 头段取**短名**、末段取成员名, 查**同一张**
    /// [`TplEnv::class_typedefs`] (成员别名表) ⇒ 不开第二套口径。
    ///
    /// `None` = 不是成员别名 (普通类名 / 嵌套枚举 / 嵌套类) 或同名冲突 ⇒ **不折**
    /// (保守: D619 那条「裸末段的属主上溯」与 D31 那条「同名嵌套枚举不许静默挑中」
    /// 都靠这一格**不命中**来维持)。
    fn member_alias_target(&self, qual_path: &str) -> Option<MangleType> {
        let (qual, member) = qual_path.rsplit_once("::")?;
        let short = qual.rsplit("::").next().unwrap_or(qual);
        let target = self.class_typedefs.get(short)?.get(member)?;
        target.clone()
    }

    /// D1102: 折叠**限定形**的类成员别名 (`canvas::size_t`)。
    ///
    /// 根因: 末段口径 (D612) 让 AST 里只剩裸名 `size_t` ⇒ 裸名折叠只会命中
    /// **全局** `size_t` (`unsigned long`) ⇒ GCC `gcc/text-art/widget.cc` /
    /// `table.cc` 报 `cannot convert '__dcc_template_text_art_size_text_art_canvas'
    /// to 'unsigned long'`。
    ///
    /// 判据: 只有**带 `::`** 的名字走这一支, 且只认**类成员 typedef**
    /// (`member_alias_target` ⇒ 同一张 `class_typedefs`); 裸名那一支**逐字不动**。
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
            // D1102: 限定形的**类成员 typedef** 先折 (它是**更具体**的一档)。
            if n.contains("::") {
                if let Some(target) = self.member_alias_target(&n) {
                    cur = target;
                    continue;
                }
            }
            match self.typedefs.get(&n) {
                Some(target) => cur = target.clone(),
                None => return cur,
            }
        }
        cur
    }

    /// D374: `n` 是不是本 TU 里登记过的**枚举类型**名 (允许 `enum X` 书写形态).
    fn is_enum_type(&self, n: &str) -> bool {
        let un = crate::cpp::sema::elaborated_tag_name(n).unwrap_or(n);
        self.enum_types.contains(un) || self.enum_types.contains(n)
    }

    /// D374: 操作数 (引用层任意多) 的核心类型是枚举吗.
    fn is_enum_operand(&self, t: &MangleType) -> bool {
        match t {
            MangleType::Class(n) => self.is_enum_type(n),
            MangleType::Reference { to, .. } | MangleType::RvalueReference { to, .. } => {
                self.is_enum_operand(to)
            },
            _ => false,
        }
    }

    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
        // D1077: cv 表与类型表**同步** push (层数恒等), 否则「按名问对象的 cv」
        // 会跨作用域层串味 (内层的 const 局部被外层同名名字看到)。
        self.scope_const.push(HashMap::new());
    }    fn pop_scope(&mut self) {
        self.scopes.pop();
        self.scope_const.pop();
    }

    fn declare(&mut self, name: String, ty: MangleType) {
        if let Some(top) = self.scopes.last_mut() {
            top.insert(name, ty);
        }
    }

    /// D1077: 登记一个名字**对象自身**是否 `const` (与 [`Self::declare`] 同一作用域层)。
    ///
    /// 与类型表分开登记的理由见 [`Self::scope_const`] 的注释: 这一位描述的是
    /// 「这一个对象」, 不是类型身份。
    fn declare_const(&mut self, name: &str, is_const: bool) {
        if name.is_empty() {
            return;
        }
        if let Some(top) = self.scope_const.last_mut() {
            top.insert(name.to_string(), is_const);
        }
    }

    /// D1077: 名字在**当前作用域链**里可见的对象自身是否 `const`。
    ///
    /// 沿作用域栈由内向外找 (与 [`Self::lookup`] 的类型查找同一顺序): 先命中的名字
    /// 遮蔽外层同名名字 ([basic.scope.hiding]/2), 所以 cv 也取同一枚。
    fn lookup_scope_const(&self, name: &str) -> Option<bool> {
        for sc in self.scope_const.iter().rev() {
            if let Some(c) = sc.get(name) {
                return Some(*c);
            }
        }
        None
    }

    /// D1077: 数据成员按名访问时, 这个**对象**是不是 `const`。
    ///
    /// 判据 ([class.mem]/6 + [expr.ref]/1):
    /// * 成员自己声明成 `const` ⇒ 该对象恒为 const (与 `*this` 无关);
    /// * 否则对象的 cv 就是 `*this` 的 cv ⇒ 当前成员函数是 `const` 成员函数时为 const。
    ///
    /// 冲突 (同短名的两个类在这一位上不一致) 与「本类没有这个成员」一律判不出 ⇒
    /// `None`, 由调用侧保守弃答 (宁可推不出, 不猜 —— 与 D284/D295 同一口径)。
    fn member_object_const(&self, name: &str) -> Option<bool> {
        let cls = self.class.as_ref()?;
        let table = self.class_field_const.get(cls)?;
        let member_const = table.get(name).copied().flatten()?;
        Some(member_const || self.cur_fn_is_const)
    }

    /// D1077: 这个名字指着的**对象**是不是 `const` (局部 / 形参 / 数据成员)。
    ///
    /// 三条来源各问一次, 都问不到就 `None` (判不出 ⇒ 保守弃答):
    /// * 数据成员 ⇒ [`Self::member_object_const`] (成员自己的 cv 与 `*this` 的 cv 之并);
    /// * 作用域内的局部 / 形参 ⇒ [`Self::lookup_scope_const`];
    /// * 全局 / 命名空间变量 ⇒ 判不出 (`TplEnv` 的 `globals` 只存类型, 不存声明的 cv)。
    fn object_const(&self, name: &str) -> Option<bool> {
        if self.class.is_some() && self.member_object_const(name).is_some() {
            return self.member_object_const(name);
        }
        self.lookup_scope_const(name)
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
            // D1067: 类外定义的 `env.class` 带限定前缀 (`pp_markup::context`), 而
            // `class_fields` 按短类名建键 (`context`) —— 只按全名查会漏掉本类字段,
            // `m_formatted_token_list->push_back<T>()` 的对象表达式于是推不出类型,
            // 成员模板请求点不登记, 调用点落 `unsupported expression kind`。短名
            // 与 sema 侧字段查找同一口径, 不引入新的身份判定。
            let short = cls.rsplit("::").next().unwrap_or(cls.as_str());
            if short != cls {
                if let Some(t) = self.class_fields.get(short).and_then(|m| m.get(name)) {
                    return Some(t.clone());
                }
            }
        }
        self.globals.get(name).cloned()
    }
}

/// 模板实例化工作表状态 (扫描 + 改写共用一份作作用域环境)
/// D413: 在一棵声明子树里找到名为 `class_name` 的类并把一枚合成成员插进它的类体。
/// 递归穿过命名空间与嵌套类；同名多处时插第一枚找到的（源流里唯一的那枚定义）。
fn inject_ctor_into_class(d: &mut CppDecl, class_name: &str, inst: &CppDecl) -> bool {
    match d {
        CppDecl::Class(c) => {
            if c.name == class_name {
                if c.members.iter().any(|m| {
                    matches!(m, CppDecl::Ctor { params, .. }
                        if *params == ctor_params_of(inst))
                }) {
                    return true;
                }
                c.members.push(inst.clone());
                return true;
            }
            c.members.iter_mut().any(|m| inject_ctor_into_class(m, class_name, inst))
        },
        CppDecl::Namespace { body, .. } => body
            .iter_mut()
            .any(|m| inject_ctor_into_class(m, class_name, inst)),
        CppDecl::Template { decl, .. } => inject_ctor_into_class(decl, class_name, inst),
        _ => false,
    }
}

/// D426: 把一枚**成员函数模板特化**归成 `MemberFn` 形状 (`this` 与类作用域就长在
/// 这个形状上)。
///
/// 类体内的成员函数模板在**解析**这一侧长的是 `FreeFn`: 带返回类型的成员模板走顶层
/// 声明机器 (`parse_template_decl` 的实体分派, 见那里的注释)。类外定义 (`S::f`) 与
/// 类模板实例的成员模板则已经是 `MemberFn`。两种书写是同一个实体 ([class.members]/1),
/// 落到调用点时都必须是「宿主类里的一枚成员」—— 按 D251 的自由函数发出会丢掉 `this`
/// (`s.f (4)` 的隐式对象参数无处可去)。静态成员本来没有 `this`, 转成 `MemberFn` 后
/// 由 `is_static` 原样带过, sema 按同一判据处理。
fn as_member_fn_shape(inst: CppDecl, owner: &str) -> Option<CppDecl> {
    match inst {
        CppDecl::MemberFn { .. } => Some(inst),
        CppDecl::FreeFn {
            ret,
            name,
            params,
            param_defaults,
            body,
            is_noexcept,
            is_static,
            is_const,
            is_volatile,
            ..
        } => Some(CppDecl::MemberFn {
            class: owner.to_string(),
            ret,
            name,
            params,
            param_defaults,
            body,
            is_virtual: false,
            is_override: false,
            is_final: false,
            // D426: 类体内成员模板 (`int f (T) const`) 经顶层声明机器产出 `FreeFn`,
            // 尾缀 cv 在解析处留存, 这里原样还原成成员函数的 cv 限定 —— 丢了 `const`,
            // `const S s; s.f (1)` 会被当成非 const 成员调用而硬拒。
            is_const,
            is_noexcept,
            is_volatile,
            is_friend: false,
            is_static,
            is_inline: true,
            is_pure_virtual: false,
        }),
        _ => None,
    }
}

/// [`inject_ctor_into_class`] 的幂等判据：同一枚特化不重复插进同一个类（两个初始化点
/// 要求同一个特化是常态，而重复的类内定义会撞上 sema 的 `redefinition of`）。
fn ctor_params_of(inst: &CppDecl) -> Vec<(String, MangleType)> {
    match inst {
        CppDecl::Ctor { params, .. } => params.clone(),
        _ => Vec::new(),
    }
}

/// D426: 把一枚**成员函数模板特化**放进宿主类体 (与 [`inject_ctor_into_class`] 同形；
/// 递归穿过命名空间 / 嵌套类 / 类模板体 —— 普通类的成员模板定义在类模板的类体里
/// 也是合法的源形状)。
///
/// 幂等键是「名字 + 形参类型表」而不是整份 AST：同一枚特化被多个调用点要求是常态，
/// 而重复的类内定义会撞 sema 的 `redefinition of`。形参**名**不参与比较 (特化的
/// 形参名可能被块作用域改名重用, 类型才是那个实体)。
fn inject_member_fn_into_class(d: &mut CppDecl, class_name: &str, inst: &CppDecl) -> bool {
    let CppDecl::MemberFn { name, params, body, .. } = inst else {
        return false;
    };
    match d {
        CppDecl::Class(c) => {
            if c.name == class_name {
                // D1174: 有体特化按真实 C++ 的形状落 —— 类内只放声明, 体由
                // `materialize_member_specialization` 以**类外定义**追加到
                // `rewritten` 末尾。D1172 把整枚特化都拦在类外, 却没有补上那条
                // 类外定义, 于是 sema 的成员查找直接报 `member '…' not found`
                // (实测 table/styled-string/pretty-print 三个 TU); 反过来把带体
                // 的特化插回类体又会让 `build_class_members` 在成员体阶段撞上
                // 后声明的类型 (json::object 的 set<array> 依赖 json::array),
                // Namespace 循环被 `?` 终止。声明/定义分离同时满足两端。
                let decl_only = if body.is_decl {
                    None
                } else {
                    let mut d = inst.clone();
                    if let CppDecl::MemberFn { body, .. } = &mut d {
                        *body = CppBody {
                            stmts: Vec::new(),
                            is_decl: true,
                        };
                    }
                    Some(d)
                };
                let to_inject = decl_only.as_ref().unwrap_or(inst);
                let same = |m: &CppDecl| match m {
                    CppDecl::MemberFn {
                        name: n,
                        params: p,
                        ..
                    } => {
                        n == name
                            && p.len() == params.len()
                            && p.iter()
                                .zip(params.iter())
                                .all(|((_, a), (_, b))| a == b)
                    },
                    _ => false,
                };
                if c.members.iter().any(same) {
                    return true;
                }
                c.members.push(to_inject.clone());
                return true;
            }
            c.members
                .iter_mut()
                .any(|m| inject_member_fn_into_class(m, class_name, inst))
        },
        CppDecl::Namespace { body, .. } => body
            .iter_mut()
            .any(|m| inject_member_fn_into_class(m, class_name, inst)),
        CppDecl::Template { decl, .. } => inject_member_fn_into_class(decl, class_name, inst),
        _ => false,
    }
}

/// D469 [dcl.init]/16 + [dcl.init.ref]/5.2.2: 一枚构造形参的类型 → 它要求的**类目标**
/// (`None` = 这一位不是类目标)。
///
/// 引用层剥掉（绑引用那一步要先造的就是被引用那一枚类的临时量），指针层**不剥** ——
/// `S *` 的目标是指针，不是 `S`，按类目标去问构造就是把指针形参读成对象形参。
fn ctor_param_class_target(t: &MangleType) -> Option<(String, Vec<MangleType>)> {
    match t {
        MangleType::Reference { to, .. } | MangleType::RvalueReference { to, .. } => {
            ctor_param_class_target(to)
        },
        MangleType::Class(n) => Some((n.clone(), Vec::new())),
        MangleType::Template { name, args } => Some((name.clone(), args.clone())),
        _ => None,
    }
}

/// D469: 实参类型是否**已经**点名了那一枚类目标 —— 是则不需要用户定义转换，本条不相干。
///
/// 只比「名字 + 元数一致」的模板实参表，不做任何「大概能转」的猜测：判据宁可少问一层
/// （= 原样保留既有的硬拒），也不要多问出一枚构造而改变别处的重载决议。
fn arg_names_class(a: &MangleType, pname: &str, pargs: &[MangleType]) -> bool {
    match a {
        MangleType::Reference { to, .. } | MangleType::RvalueReference { to, .. } => {
            arg_names_class(to, pname, pargs)
        },
        MangleType::Class(n) => n == pname,
        MangleType::Template { name, args } => name == pname && args == pargs,
        _ => false,
    }
}

struct TplResolver<'a> {
    reg: &'a mut TemplateRegistry,
    env: TplEnv,
    /// 已入过工作表的**类**实例化 key (保证终止 + 子树短路)
    seen_class: HashSet<String>,
    /// D(emit-order): 当前类体里引入的**嵌套类型名** (嵌套类 / typedef / 枚举)。
    ///
    /// 用来挡一条硬伤: [class.mem]/7 说类体是 complete-class context —— 嵌套类型
    /// (`struct urlifier_stack_node` 那一族) 在类体闭合之前**不完整**。拿它当
    /// 模板实参在**类体内部**发起实例化, 落出来的实例挂在**顶层**, 那里根本
    /// 找不到那个嵌套类型 (`invalid use of incomplete type
    /// 'urlifier_stack_node'`, 实测 `gcc/diagnostic.h` 的
    /// `auto_vec<urlifier_stack_node> *m_urlifier_stack;`)。
    ///
    /// 所以成员类型里的模板 id 只有**不提及**本类嵌套类型时才在这里发实例请求;
    /// 那一族交给使用点 (类已完整) 去实例化。
    cur_class_nested_types: HashSet<String>,
    /// 已入过工作表的**函数**实例化 key
    ///
    /// M51: 两类 key 分开存放: `key_for` 只看 "名字+实参", 同名同类参的
    /// 类模板与函数模板 (如 `struct hash<T>` 与 `hash<T>()`) 共用一个集合
    /// 会让后者被静吞掉 → 调用点找不到符号.
    seen_fn: HashSet<String>,
    /// D413: 走查期间攒下的**构造函数模板需求** (宿主类名, 实参类型表)。
    /// 结算在 [`Self::apply_ctor_demands`] —— 必须晚于全部实例类产出。
    ctor_demands: Vec<(String, Vec<MangleType>)>,
    /// D469 [dcl.init]/16 + [dcl.init.ref]/5.2.2: 「往下问一层」那一问的**单独一条队列**。
    ///
    /// 分成两条而不是复用 [`Self::ctor_demands`]，为的是把链长钉成**结构上的一层**：
    /// 这一条处理时不许再下问。[conv]/4 一条隐式转换序列里用户定义转换至多一枚，
    /// 而复用同一条队列时去重只看当轮清单（每轮 `take` 清空），`A→B→A` 那种形参会
    /// 在不动点里无限增殖 —— 与 `D321` 立的「无界申请 = 整机 OOM」同一类事故，这里
    /// 从结构上不给它机会。
    ctor_param_demands: Vec<(String, Vec<MangleType>)>,
    /// D426 [temp.decls]/1.2 + [class.members]/1: 走查期间攒下的**成员函数模板调用**
    /// `s.f (4)` —— `(宿主类名, 候选键, 候选下标, 模板实参表)`。
    ///
    /// 与构造需求同一条纪律：结算 ([`Self::apply_member_demands`]) 必须晚于全部实例类
    /// 产出。使用点 (`T<int> t; t.f (4)`) 走在实例类产出的**前面**，那一刻 `T<int>`
    /// 的类体还不在 `rewritten` / `out` 里，当场注入无处可放。
    /// `(宿主短名, 属主限定名, 规范名, 模板下标, 实参)`。
    /// 两个名字并存的原因见 [`Self::push_member_demand`] 的 D1181 注释。
    member_demands: Vec<(String, String, String, usize, Vec<MangleType>)>,
    /// D1174: 已追加到 `rewritten` 的**类外成员特化定义**签名集合。
    ///
    /// 同一模板的不同特化可能折出同一形参表 (`push_back<pp_token_begin_quote>()` 与
    /// `push_back<pp_token_end_quote>()` 都是 `void push_back()`); dcc 的方法符号不带
    /// 模板实参, 两条类外定义会撞 ODR。按 (宿主, 名字, 形参表, cv/static) 去重,
    /// 与类内注入那枚「同签名只留一条」的既有纪律同一口径。
    emitted_member_defs: HashSet<String>,
    /// D204: 走查期间有没有出现过「限定成员模板调用因基类实例尚未成体而答不出
    /// 属主」的调用点。置位时 [`Self::apply_deferred_static_member_tpl`] 在全部实例
    /// 产出之后对声明再走一遍改写 (与 D413/D426 同一条结算纪律)。
    deferred_static_member_tpl: bool,
    /// D204: 是否正在 [`Self::apply_deferred_static_member_tpl`] 的结算轮里。
    /// 置位时 `fn_inst_point` 按使用点落位 (定义锚点可能晚于调用点所在实例)。
    in_deferred_pass: bool,
    /// D618 关门命中: 显式 template-id 的成员调用因「非模板同签名成员在场」
    /// ([temp.arg.explicit]/3, 界外红线 `D622`) 被 [`Self::record_member_demand_explicit`]
    /// 拒绝。与普通登记失败 (交回 sema 的普通成员决议) 不同, 这一格 sema 分不清
    /// 同名同签名的两个实体, 静默剥掉 `<显式实参>` 会挑中非模板那一支 (实测
    /// `s.f<int> (4)` 读 4 / g++ 5) —— 因此 arm (d) 消费这一位时**保留**
    /// `MemberTemplate` 原形, 让 sema 如实硬错。
    d618_closed_door: bool,
    /// D374: 运算符模板的**推导结果缓存** —— `(op 编码, 左操作数类型键, 右操作数类型键)`
    /// → 候选推导结果。
    ///
    /// WHY 必须有: 同一枚源码表达式会被**每个**包含它的实例体各走一遍 (实例体是
    /// 模板体的副本), 而每次推导都要 `substitute_type` 整条签名 —— `poly_int` 一族
    /// 的返回类型是 `poly_result<Ca, if_nonpoly<Cb>::type>::type`, 单次推导会牵出
    /// 若干类模板实例。实测 (D374 侦察) 去掉缓存后 `gencheck.cc` / `genconditions.cc`
    /// 在 30 秒内挂起、CPU 满载。缓存键只含**操作数类型**, 而推导的输入正是形参表
    /// 与实参类型, 与位置无关 ⇒ 命中即同一答案 (SFINAE 结论也稳定)。
    binop_deduce_cache: HashMap<(String, String, String), Option<(usize, Vec<MangleType>)>>,
    /// D413: 当前走查到的函数**返回类型**。`return e;` 是一枚构造请求点（[dcl.init.return]：
    /// 返回值按目标类型初始化），而目标类型只有这里拿得到 —— 体里的 `return 4;` 从
    /// `e` 本身看不出它要初始化一个 `S`。
    cur_ret_ty: Option<MangleType>,
    /// D413: `(类名, mem-initializer 条目名)` → 那条初始化**落到哪个类**。
    ///
    /// mem-initializer 的条目只带名字 (`CppCtorInit::name`)，而「这一格初始化的是哪个类」
    /// 这一问有三个来路：成员 (`: s(x)` → 成员的声明类型)、基类 (`: B(x)` / 依赖基类
    /// `: storage(x)` → 那条 `BaseSpec` 的类型) 与**委托** (`: A(x)` → 本类自己,
    /// [class.base.init]/9；`D477` 缺的就是这第三半)。修前只记成员那一半，于是基类那一圈
    /// 根本不发构造请求 —— 实测 `struct B { template<typename T> B(const T&); };
    /// struct D : B { D(long x) : B(x) {} };` 停在
    /// `no matching function for call to 'B::B(long)' while initializing base 'B'`。
    /// 合成一张表而不是两张：一条问句一份真源，两类来路在同一个插入点登记
    /// （走到 `CppDecl::Class` 臂时成员与基类都是现成的），不另起一趟全 AST 扫描。
    init_target_tys: HashMap<(String, String), MangleType>,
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
    /// D440: **当前走查语境**里仍在作用域的模板形参名 —— 依赖判定 ([temp.dep]) 的
    /// 真源。实例体在走查前已按实参代入, 所以唯一可能残留的形参名来自**生成它的
    /// 那枚模板** ([`TemplateRegistry::instance_dep_params`]); 源模板项
    /// (`in_template_body`) 才用该模板自己的形参名。
    ///
    /// 过去这里直接用本 TU **全体**模板形参名: `hash_set<K*>` 的全局具体类 `K` 与
    /// libstdc++ `template<typename K, typename V>` 的形参 `K` 撞名, 实例体里的
    /// `K*` 被判成依赖 ⇒ `std::move (value_type &)` 永不单态化。作用域化之后,
    /// 只有生成该体的模板的形参名才可能算依赖 (真残留 = 代入缺口, 仍保守拦下)。
    ctx_dep_params: HashSet<String>,
    /// D440: 函数模板实例名 → 源模板的形参名 (同 [`Self::ctx_dep_params`] 的上界,
    /// 用于体已被代入但仍可能因代入缺口残留形参名的情形)。
    fn_inst_dep: HashMap<String, HashSet<String>>,
    /// D264 [local.classes]: 当前项的**体里**引入的块作用域类型名 (展平)。
    ///
    /// 引用收集那一路已在 [`RefSink::push_ref`] 里挡住; 这一份是给「调用点推导」
    /// (`TplResolver::decl` 走的路, 不经 push_ref) 用的同一判据。
    body_local_types: Vec<String>,
    /// D321 [local.classes] + [temp.inst]/2: 本 TU 内**由实例成员体重铸改名出来的**
    /// 块作用域类型名 (`gcc/vec.h:1387` 的 `struct alignas (T) U {…}` → `…_U`)。
    ///
    /// 与上面那份的分工不是重复, 而是**两条不同的来源**: `body_local_types` 是收集器
    /// 从语法上现认的 (定义还躺在体里); 这一份是 [`recreate_instance_block_scope_classes`]
    /// 把定义前置成类成员并改名**之后**留下的账 —— 那一刻起「它是块作用域类型」这个
    /// 事实再也不可从语法看出来, 只能由铸名的那一处登记 (真源)。
    ///
    /// 为什么必须登记 (D321 的实测现场): 类模板的实参表里出现这种名字时, 新实例的
    /// 成员体**又**会重铸一个自己的 `U′′`, 而 `U′′` 再作实参 ⇒ 每轮名字更长、请求更多,
    /// 41k 行的预处理产物爬到 2666 MB 仍不收口。真实 C++ 在这里是**终止**的, 因为
    /// [temp.inst]/2 根本不实例化那些成员体 (`embedded_size` 从未被使用), 所以链条只
    /// 走一层。判据落在这里 (= 实参含体重铸名 ⇒ 该实例按「只要布局」处理) 才是与 g++
    /// 等价的形状, 而不是给循环配一个数字上限。
    ///
    /// 被排除的替代方案: ①「直接拒绝这条实例化请求」= 回到 D264 那条判据, 会把
    /// `sizeof (vec_embedded)` 需要的布局一起丢掉 (D308 正是为了留住它才改名的);
    /// ②「按名字长度/实例条数封顶」= 把失控换成静默截断, 台账 D321 明令不许。
    minted_body_local_types: HashSet<String>,
    /// D321: 实例化深度撞上限时记下的**那一条**诊断 (带失控构造的名字)。
    ///
    /// 这是最后一道兜底, 不是 D321 的修法本体: 修好自增殖的类后正常源码绝不会再走到
    /// 这里 (实测 `vec.h` 一族最深 3 层)。限额与解析期嵌套深度共用
    /// [`crate::cpp::template_depth::MAX_TEMPLATE_DEPTH`], 见该模块的 WHY。
    resource_limit: Option<String>,
    /// D321 sema 面：同一类模板在本 TU 内产生的**不同特化**数，用来量「同一模板的
    /// 实例化链」。无限递归模板 (`deep<N> -> deep<N+1>`) 每层实参都不同，实例名是
    /// **平铺编号** (`__dcc_template_deep_n36738`)，`instance_name_depth` 数前缀恒为 1
    /// ⇒ 旧闸永远不触发。链长 ≤ 同模板特化数，因此特化数撞 `MAX_TEMPLATE_DEPTH`
    /// 是链失控的保守判据。命中走 `resource_limit` **硬报错**，不是静默截断 ——
    /// `minted_body_local_types` 注释里排除的「按实例条数封顶」指的正是后者。
    /// 阈值与 g++ `-ftemplate-depth=900` 同源，不另发明常数。
    class_inst_counts: HashMap<String, u32>,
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
    /// D1099 [dcl.typedef]/1 + [basic.lookup.qual]/1: **成员别名**表 (键 =
    /// `Owner::member` 的限定形态), 供引用走查器穿透「限定写的成员别名」。
    ///
    /// 真源是 [`TemplateRegistry::member_typedefs`] (D235 立的成员别名唯一真源,
    /// 键 = 限定形态 + 短形态两份)。共享一份, 每个队列项的 `RefSink` 只 `clone`
    /// 一个 `Rc` —— 与上面的 `aliases` 同一姿态。
    member_aliases: std::rc::Rc<HashMap<String, MangleType>>,
    /// D360: 见 [`RefSink::fn_rets`]。表挂在 resolver 上而不是 sink 上, 因为每个
    /// 队列项都新建一枚 sink, 而「函数声明先于使用点被走过」正是这张表的前提。
    fn_rets: std::rc::Rc<std::cell::RefCell<HashMap<String, Vec<MangleType>>>>,
    /// D374: 函数模板实例的 C 名 -> 该模板**规范名里的命名空间前缀**
    /// (`wi::lts_p` -> `wi`)。
    ///
    /// 实例体在声明流里是顶层的自由函数 (`__dcc_tplfn_wi_lts_p_…`), 但体里的
    /// **未限定**名字必须按模板定义所在的作用域查找 ([basic.lookup.unqual]):
    /// `wi::lts_p` 体里的 `get_binary_precision (x, y)` 命中的是
    /// `wi::get_binary_precision` —— 后者在 GCC 头里写在全局作用域、只有限定名,
    /// 裸名在注册表里根本不存在。少了这一层语境, 调用原样落到 sema, 报
    /// `undeclared identifier: get_binary_precision` (polyres 实测)。
    fn_inst_ns: HashMap<String, String>,
    /// D376: 成员模板实例的**外层命名空间** (`{实例类名}::{成员}` 的登记键里没有
    /// 命名空间, 而实例体里未限定名的查找起点是类模板定义所在的命名空间)。
    ///
    /// 由注册表的 `instance_identity` 反查主模板规范名得到 (`wi::int_traits` →
    /// `wi`), 与 `fn_inst_ns` 分开存: 后者仍是候选查找的第一站 (类作用域),
    /// 前者只用于「把裸名改写成定义处可见的限定名」。
    fn_inst_outer_ns: HashMap<String, String>,
    /// 走查函数体期间的命名空间语境: 由实例 C 名查 [`Self::fn_inst_ns`], 或由
    /// 词法上的 `namespace` 声明压入。只影响未限定调用名的候选查找。
    fn_lookup_ns: Option<String>,
    /// 走查函数体期间**外层命名空间** (见 [`Self::fn_inst_outer_ns`])。
    fn_outer_ns: Option<String>,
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
                if dbg_deps() {
                    let (ck, cn) = decl_kind_name(&self.out[self.current_out.unwrap_or(0)].2);
                    let (k, nm) = decl_kind_name(&decl);
                    eprintln!("[tpl] pend-site=push_out cur=#{} {} {} new=#{} {} {}", self.current_out.unwrap_or(0), ck, cn, idx, k, nm);
                }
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

    /// D451: 实参表里点名了「另一枚实例的**嵌套类**」⇒ 那枚包围实例是本项的被依赖者,
    /// 把这条边补进 `deps` (被依赖者先发射, 且 D244 的落位上界沿边下传)。
    ///
    /// 为什么 `collect_template_refs_from_*` 那一趟拿不到这条边: 嵌套名早在单态化时就被
    /// [`crate::cpp::template::nested_instance_name`] 摊平成一根普通 `Class(裸名)` 叶,
    /// 「由谁产出」这个事实从类型文本上消失了, 收集端对它就只剩一次别名穿透
    /// (见 `TemplateRegistry::nested_entity_owner` 的 WHY)。缺这条边时的实测
    /// (`gcc/genattr.cc`): `hash_table<…_hash_entry>` 被原生类 `mem_usage` 的 D244 上界
    /// 拉到 3890, 而它的包围类 `hash_map<…>` 留在自己的首次请求 4829 ⇒ 到站那一格只有
    /// 前向占位, `__has_trivial_destructor (hash_entry)` 判 incomplete
    /// (generator 18/23 TU 榜首)。
    ///
    /// 只连**已经在 `out` 里**的包围实例: 摊平名只可能由 `instantiate_class` 铸出, 而
    /// 本文件里每一次铸名都紧跟一次 `push_out`, 所以「查不到」只剩一种情形 —— 本项就是
    /// 那枚包围类自己 (自环, 按 `push_out` 同一判据跳过)。不在此处补发实例化请求:
    /// 那会把一次铸名变成一次递归请求, 而 D321 的失控防线正是按请求数计的。
    fn note_nested_entity_deps(&mut self, consumer: usize, args: &[MangleType]) {
        let mut names: Vec<String> = Vec::new();
        for a in args {
            collect_class_names_in_type(a, &mut names);
        }
        self.note_nested_owner_deps(Some(consumer), &names, 0);
    }

    /// D451 的实现体 (判据与上条同一份, 只是来路不同: 这条收的是**名字**, 上面那条从
    /// 实参树里取名字)。`consumer = None` 表示本项是**原生**声明 —— 它不在 `out` 里,
    /// 挂不了依赖边, 于是改记一条落位上界 (D244 同一手法: 上界把包围类连同它的被依赖者
    /// 一起提到原生消费者之前)。
    fn note_nested_owner_deps(
        &mut self,
        consumer: Option<usize>,
        names: &[String],
        use_point_top: usize,
    ) {
        let mut owners: Vec<usize> = Vec::new();
        for n in names {
            let Some(owner) = self.reg.nested_owner_of(n) else {
                continue;
            };
            let owner = owner.to_string();
            let Some(idx) = self
                .out
                .iter()
                .position(|(_, _, d)| matches!(d, CppDecl::Class(cc) if cc.name == owner))
            else {
                continue;
            };
            if Some(idx) != consumer && !owners.contains(&idx) {
                owners.push(idx);
            }
        }
        match consumer {
            Some(c) => {
                for idx in owners {
                    if !self.deps[c].contains(&idx) {
                        if dbg_deps() {
                            let (ck, cn) = decl_kind_name(&self.out[c].2);
                            let (k, nm) = decl_kind_name(&self.out[idx].2);
                            eprintln!(
                                "[tpl] dep-add nested-owner cur=#{} {} {} -> #{} {} {} names={:?}",
                                c, ck, cn, idx, k, nm, names
                            );
                        }
                        self.deps[c].push(idx);
                    }
                }
            },
            None => {
                for idx in owners {
                    if std::env::var("DCC_TPL_DEBUG").is_ok() {
                        // 「谁给我压了上界」—— cap 只记 (槽位, 上界) 二元组, 不留在
                        // 依赖图上, 事后只能靠这一行把原生消费者认出来。
                        let (k, nm) = decl_kind_name(&self.out[idx].2);
                        eprintln!(
                            "[tpl] cap#{} {} {} <= {} (原生消费者, 嵌套类所有者)",
                            idx, k, nm, use_point_top
                        );
                    }
                    self.caps.push((idx, use_point_top));
                }
            },
        }
    }

    /// 按依赖边重排 `out`, 返回最终 (锚点, 实例化点, 声明) 序列.
    fn finalize_out(&mut self) -> Vec<(usize, InstPoint, CppDecl)> {
        let dbg_tpl = std::env::var("DCC_TPL_DEBUG").is_ok();
        let order = emit_order(self.out.len(), &self.deps);
        if dbg_tpl {
            if let Ok(filter) = std::env::var("DCC_TPL_DEPS") {
                // `DCC_TPL_DEPS=名字片段`: 打印该实例的**直接依赖**名单。
                // 「谁把我按到这一格」在上界那条边上只有槽位, 依赖边的来路则完全
                // 看不出来 —— 跨链污染 (两个不相干的 hash_table 链) 得先看见这条边。
                for i in 0..self.out.len() {
                    let (k, nm) = decl_kind_name(&self.out[i].2);
                    if !nm.contains(&filter) {
                        continue;
                    }
                    for &c in &self.deps[i] {
                        let (ck, cn) = decl_kind_name(&self.out[c].2);
                        eprintln!("[tpl] dep#{} {} {} -> #{} {} {}", i, k, nm, c, ck, cn);
                    }
                }
            }
        }
        // D(opts-diagnostic): 把每枚实例**直接依赖**的类实例名摘出来, 挂到
        // [`InstPoint::class_deps`] 上。下沉进命名空间节点的类实例 (见
        // [`merge_instantiated`]) 与留在顶层的依赖者之间的先后, 靠这张表维持 ——
        // D250 的「类在前、函数在后」只在 `out` 内部成立, 下沉那一步会把它倒过来。
        //
        // 取的是**传递闭包**: 类实例 C 可能被类实例 D 依赖 (基类子句), 而 D 又被
        // 顶层函数 F 依赖 —— 顶层那枚 F 要求 C 在它之前完整, C 就不能下沉。
        //
        // 必须在 `self.out` 被搬走**之前**算: `slots` 里的项随 `emit_seq` 逐个取走,
        // 取走后 `self.out[c]` 已经拿不到了。`order` 是后序 (被依赖者在前), 所以
        // 一遍正向扫就能把闭包算齐。
        let mut class_closure: Vec<Vec<String>> = vec![Vec::new(); self.out.len()];
        for &n in &order {
            let mut acc: Vec<String> = Vec::new();
            for &c in &self.deps[n] {
                if let CppDecl::Class(cc) = &self.out[c].2 {
                    acc.push(cc.name.clone());
                }
                acc.extend(class_closure[c].iter().cloned());
            }
            acc.sort();
            acc.dedup();
            class_closure[n] = acc;
        }
        let class_deps_of: Vec<Vec<String>> = class_closure;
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
        for &(i, c) in &caps {
            if i < cap.len() && c < cap[i] {
                cap[i] = c;
            }
        }
        for &n in order.iter().rev() {
            for &c in &self.deps[n] {
                if cap[n] < cap[c] {
                    if dbg_tpl {
                        // 上界沿依赖边下传的**每一条**: 跨链污染 (`mem_usage` 那条
                        // 2119 按到 `per_source_line_info` 那条 2801 上) 只能靠这条
                        // 边看出来, `cap-origin` 只记直接来源。
                        let (kd, nd) = decl_kind_name(&self.out[c].2);
                        let (kn, nn) = decl_kind_name(&self.out[n].2);
                        eprintln!(
                            "[tpl] cap-relax dep#{} {} {} <= cap of dependent#{} {} {} ({})",
                            c, kd, nd, n, kn, nn, cap[n]
                        );
                    }
                    cap[c] = cap[n];
                }
            }
        }
        if std::env::var("DCC_TPL_DEBUG").is_ok() {
            // 「这一格的上界是谁给的」—— `caps` 只是 (槽位, 上界) 二元组, 记不出
            // 来源; 逐条打出来才能看出是不是被**下游**那条边一起按下去的
            // (diagnostic-path 的 `per_source_line_info` 就是这条)。
            for &(i, c) in &caps {
                if i < self.out.len() {
                    let (k, nm) = decl_kind_name(&self.out[i].2);
                    eprintln!("[tpl] cap-origin slot={} {} {} cap={}", i, k, nm, c);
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
            // D(opts-diagnostic): 挂上这枚实例直接依赖的类实例名 (见上)。
            p.class_deps = class_deps_of[n].clone();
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
                class_deps: Vec::new(),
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
        // D204: 结算轮 (`apply_deferred_static_member_tpl`) 里新产出的函数实例只被
        // 这一遍走查的声明调用, 落位必须**早于调用者**。`def_anchor` 是成员模板的
        // 注册锚点 (源声明位置), 它常常晚于调用点所在实例, 拿它当 POI 会把定义排到
        // 调用者之后 ⇒ `undeclared identifier: __dcc_tplfn_…`。按 [temp.point]/1
        // 退回使用点: `merge_instantiated` 的 `a <= i` 会把实例插到调用者那一格之前。
        if self.in_deferred_pass {
            return self.point.clone();
        }
        // D204: 实例成员模板候选的限定名 (`__dcc_template_…::f`) 不是源声明名,
        // `TemplateRegistry::anchor_of` 答 `usize::MAX` (「表里没有」)。直接拿它当
        // POI 会把函数定义扔到 TU 末尾、排在调用点之后, sema 于是报
        // `undeclared identifier: __dcc_tplfn_…`。没有可用定义锚点时按
        // [temp.point]/1 退回使用点, 由 `merge_instantiated` 的 `a <= i` 插到调用者
        // 之前; 绝不把 `usize::MAX` 这个哨兵当成一个真实的顶层下标。
        if def_anchor == usize::MAX {
            return self.point.clone();
        }
        if !self.in_class_ctx {
            let p = self.inst_point(def_anchor);
            // D(sp): 调用点本身落在一枚**已产出实例**里时 (`current_out` 有值),
            // 被调函数定义不许排到它之后 —— 定义锚点是成员模板的源声明位置, 可能
            // 比调用者所在实例更靠后, 于是 `undeclared identifier: __dcc_tplfn_…`
            // (实测 spellcheck.cc 的
            // `wi::get_binary_precision_163_…` → `int_traits<…>::get_binary_precision_749_…`)。
            // 顶层锚点钳回调用者那一格, 由 `merge_instantiated` 的 `a <= i` 插到
            // 调用者之前; 命名空间链不动 (那是另一条轴)。
            if self.current_out.is_some() && p.top > self.point.top {
                let mut p = p;
                p.top = self.point.top;
                return p;
            }
            return p;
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
                class_deps: Vec::new(),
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

    /// D321 [local.classes] + [temp.inst]/2: 这批实参有没有提到「某枚实例的成员体里
    /// 重铸改名出来的块作用域类型」。
    ///
    /// 与 [`Self::refs_body_local_type`] 不是同一条判据的两次实现: 那边判的是「定义还
    /// 躺在**本项**体里的语法局部类型」(D264: 这种特化不属于本 TU ⇒ 整条请求不生成);
    /// 这边判的是已经被 D308 前置成类成员、名字里带所属实例的那种类型 —— 它的所属项
    /// 早就不是「本项」了 (请求由上一枚实例的体发出, 目标是**新**实例), 按 D264 那样
    /// 直接拒掉会丢掉 `sizeof (vec_embedded)` 要的布局。所以两条判据动作不同:
    /// 那边不生成, 这边生成但只按布局 (成员体降回纯声明)。
    fn request_hit_minted_local_type(&self, args: &[MangleType]) -> bool {
        if self.minted_body_local_types.is_empty() {
            // 绝大多数 TU 一次都不铸体局部名: 空集直接返回, 不摊平、不加锁、不分配。
            return false;
        }
        let flat: Vec<String> = self.minted_body_local_types.iter().cloned().collect();
        args.iter().any(|a| crate::cpp::template::type_mentions_name(a, &flat))
    }

    /// D616: 链式静态访问 `Head<A>::link<B>::member` 的落地。
    ///
    /// 表达式侧只需要**链尾类型成体** (常量读取 / 静态成员解析都要按类体查), 而
    /// 链上每一枚带实参的成员类模板在本 TU 里都没有实例 —— 类型侧的
    /// [`TemplateRegistry::resolve_links`] 是就地代入 (`class_member_class_here`),
    /// 交出的名字没进 `inst_cache`, sema 按名字查类体就查空。这里按与类型侧**同一条**
    /// 命名公式 ([`TplResolver::member_link_instance`]) 把每一段实例发出去, 于是
    /// 「解析出来的类型名」与「真实存在的类符号」是同一个。
    fn instantiate_static_access_chain(&mut self, name: &str, args: &[MangleType], links: &[TplSegment]) {
        self.instantiate_class_ref(name, args);
        if links.is_empty() {
            return;
        }
        let canon = self.reg.canonical_name(name);
        let folded = self.reg.normalize_template_id(&canon, args);
        // 头段实例化失败 (体重铸 / 不属于本 TU 等) 时链无从下钻 —— 与类型侧同样
        // 如实落空, 不猜。
        let Some(head) = self.reg.instance_class_name(&canon, &folded) else {
            return;
        };
        let mut cur = head;
        let mut owner = self.reg.class_decl_named(&cur);
        for link in links {
            let Some(oc) = owner.clone() else {
                return;
            };
            let Some(nested) = self.reg.member_link_instance(&oc, link) else {
                return;
            };
            if !link.args.is_empty() {
                let home = self.reg.canonical_name(&format!("{}::{}", cur, link.name));
                let key = TemplateRegistry::key_for(&home, &self.reg.fold_args(&link.args));
                let known = self.reg.inst_cache.contains_key(&key)
                    || self.reg.inst_cache.values().any(|d| {
                        matches!(d, CppDecl::Class(c) if c.name == nested.name)
                    });
                if !known {
                    self.reg.inst_cache.insert(key.clone(), CppDecl::Class(nested.clone()));
                    self.reg.inst_order.push(key);
                    // D616: 链尾实例与 `instantiate_class` 那条主路同一份身份账 ——
                    // 没有它, 读取口对链尾类体里的相对限定符只能落到全局那一格
                    // (`n::tr<int>::Box<Shadow::v>::got` 会读成全局的 1)。
                    self.reg.note_chain_instance_identity(
                        &nested.name,
                        &cur,
                        &link.name,
                        &self.reg.fold_args(&link.args),
                    );
                    self.emit_chain_instance(nested.clone(), name);
                }
            }
            cur = nested.name.clone();
            owner = Some(nested);
        }
    }

    /// D616: 把链上实例出来的嵌套类按普通实例的落地口径发出去 (登记成员模板 / 补
    /// 书写点 / 记落位 / 进队列), 三处口径与 `instantiate_class_ref` 逐条对齐。
    fn emit_chain_instance(&mut self, nested: ClassDecl, head_name: &str) {
        let mut decl = CppDecl::Class(nested);
        if let CppDecl::Class(c) = &decl {
            index_class(&mut self.env, c, Some(&self.reg));
            let n = c.name.clone();
            self.reg.register_instance_member_templates(&n, c);
        }
        if let CppDecl::Class(c) = &decl {
            if is_instance_class_name(&c.name) {
                // D616: 书写点是**主模板声明处**那一层, 由身份账回推 (合成名没有词法意义)。
                let scope = QScope {
                    class: None,
                    path: self.reg.declared_scope_path(&c.name.clone()),
                };
                q_decl(&mut decl, &scope, &self.reg);
            }
        }
        let anchor = self.reg.anchor_of(head_name);
        let point = self.inst_point(anchor);
        self.body_derived = self.class_request_from_body();
        let out_idx = self.push_out(point.clone(), decl.clone());
        self.body_derived = false;
        self.queue.push_back(QueueItem {
            decl,
            out_index: Some(out_idx),
            in_template_body: false,
            point,
        });
    }

    /// D(emit-order): 成员类型里的类模板 id —— 发实例请求 (见
    /// [`Self::request_type_instances`]), 但**类体内部**要挡掉「实参提及本类嵌套
    /// 类型」那一族 (见 [`Self::cur_class_nested_types`] 的注释: 那会在类体闭合前
    /// 实例化一个「顶层找不到嵌套类型」的实例)。
    fn request_member_type_instances(&mut self, ty: &MangleType) {
        if self.mentions_cur_class_nested_type(ty) {
            return;
        }
        self.request_type_instances(ty);
    }

    /// 这个类型里有没有提到**当前类的嵌套类型名**。
    fn mentions_cur_class_nested_type(&self, ty: &MangleType) -> bool {
        if self.cur_class_nested_types.is_empty() {
            return false;
        }
        fn walk(ty: &MangleType, names: &HashSet<String>, hit: &mut bool) {
            if *hit {
                return;
            }
            match ty {
                MangleType::Class(n) => {
                    if names.contains(n) {
                        *hit = true;
                    }
                },
                MangleType::Template { args, .. } => {
                    for a in args {
                        walk(a, names, hit);
                    }
                },
                MangleType::Pointer { to, .. }
                | MangleType::Reference { to, .. }
                | MangleType::RvalueReference { to, .. }
                | MangleType::Qualified { to, .. } => walk(to, names, hit),
                MangleType::Array(e, _) | MangleType::ArrayDyn(e, _) => walk(e, names, hit),
                MangleType::Complex(e) => walk(e, names, hit),
                MangleType::Function { ret, params } => {
                    walk(ret, names, hit);
                    for p in params {
                        walk(p, names, hit);
                    }
                },
                MangleType::MemberPointer { class, pointee, .. } => {
                    walk(class, names, hit);
                    walk(pointee, names, hit);
                },
                _ => {},
            }
        }
        let mut hit = false;
        walk(ty, &self.cur_class_nested_types, &mut hit);
        hit
    }

    /// 一个类体里引入的**嵌套类型名** (嵌套类 / typedef / 枚举)。
    fn nested_type_names(c: &ClassDecl) -> HashSet<String> {
        let mut out = HashSet::new();
        for m in &c.members {
            match m {
                CppDecl::Class(nested) => {
                    out.insert(nested.name.clone());
                },
                CppDecl::Typedef { name, .. } => {
                    out.insert(name.clone());
                },
                CppDecl::Enum { name, .. } => {
                    out.insert(name.clone());
                },
                _ => {},
            }
        }
        out
    }

    /// D1055: 同一枚嵌套类型的**所有拼写** —— 短名 / 限定名 / 平铺名。
    ///
    /// 护栏 [`Self::mentions_cur_class_nested_type`] 按名字比对, 而**模板实参**那一侧
    /// 记的往往不是短名: 实测 `gcc/diagnostic.h:904`
    /// `auto_vec<urlifier_stack_node> *m_urlifier_stack;` 发出的实例请求是
    /// `auto_vec<diagnostic_context_urlifier_stack_node,n0>`
    /// (`DCC_TPL_DEBUG=1` 实测) ⇒ 只拿**短名**比对就 **miss** ⇒ 那道「类体内部不要拿
    /// 本类嵌套类型当模板实参」的护栏形同虚设 ⇒ 请求在类体闭合前照发 ⇒ 实例落在
    /// 顶层、那里找不到那个嵌套类 ⇒ `invalid use of incomplete type
    /// 'urlifier_stack_node'` (实测 `gcc/diagnostic.cc`)。
    ///
    /// 三种拼写都要收:
    /// * **短名** `urlifier_stack_node` —— 类体里的成员声明按源码写的就是它;
    /// * **限定名** `diagnostic_context::urlifier_stack_node` —— 类作用域解析给出的形状;
    /// * **平铺名** `diagnostic_context_urlifier_stack_node` —— [`nested_instance_name`]
    ///   那条编码 (`::` 摊平成 `_`), 也是实例名里实际出现的那一形。
    ///
    /// 只收**本类**的嵌套类型 (不收基类的) ⇒ 护栏的范围与「本类体引入的嵌套类型名」
    /// 这一族保持一致。
    fn nested_type_spellings(c: &ClassDecl, names: &HashSet<String>) -> HashSet<String> {
        let mut out: HashSet<String> = names.clone();
        for n in names {
            if n.contains("::") {
                continue;
            }
            out.insert(format!("{}::{}", c.name, n));
            out.insert(crate::cpp::template::nested_instance_name(&c.name, n));
        }
        out
    }

    /// D(emit-order): 把一个**类型**里出现的类模板 id 逐个登记为实例 (重写侧)。
    ///
    /// 为什么要有这半: 收集侧 ([`collect_template_refs_from_type`]) 走的是**源码**里的
    /// 类型, 而实例类的成员类型是**代入之后**才有的 (主模板体里的 `T` 已被换成
    /// 具体类型) —— 那一份模板 id 只有重写侧看得见。少这一半, 成员类型里的实例就
    /// 没有「被属主类依赖」这条边, 发射顺序会把它排在属主类**之后**, sema 按序建类
    /// 时字段类型还不完整。
    ///
    /// 登记走 [`Self::instantiate_class_ref`] 同一真源 —— 它既发实例, 也记
    /// 「被依赖者在前」那条边 (与 D203 成员访问那一臂同一条路)。
    fn request_type_instances(&mut self, ty: &MangleType) {
        match ty {
            MangleType::Template { name, args } => {
                let (n, a) = (name.clone(), args.clone());
                self.instantiate_class_ref(&n, &a);
                for arg in a.iter() {
                    self.request_type_instances(arg);
                }
            },
            MangleType::Pointer { to, .. }
            | MangleType::Reference { to, .. }
            | MangleType::RvalueReference { to, .. }
            | MangleType::Qualified { to, .. } => self.request_type_instances(to),
            MangleType::Array(elem, _) | MangleType::ArrayDyn(elem, _) => {
                self.request_type_instances(elem)
            },
            MangleType::Complex(inner) => self.request_type_instances(inner),
            MangleType::Function { ret, params } => {
                self.request_type_instances(ret);
                for p in params.iter() {
                    self.request_type_instances(p);
                }
            },
            MangleType::MemberPointer { class, pointee, .. } => {
                self.request_type_instances(class);
                self.request_type_instances(pointee);
            },
            MangleType::MemberPtrConst { class, pointee, .. } => {
                self.request_type_instances(class);
                if let Some(p) = pointee.as_ref() {
                    self.request_type_instances(p);
                }
            },
            _ => {},
        }
    }

    fn instantiate_class_ref(&mut self, name: &str, args: &[MangleType]) {
        // D1079 [temp.type]/1: 留一份**书写形态**的 (名字, 实参表) —— 查找端手上
        // 的就是这一份, 而实例类名是按**规范形态**铸出来的 (裸类名实参归一到它
        // 唯一的命名空间限定名, 见 D204)。两者对不上时, 查找端就得靠这张登记
        // 找到登记端那一枚。登记在下面铸出实例名之后落账。
        let raw_name = name.to_string();
        let raw_args = args.to_vec();
        // D1105 [basic.lookup.qual]/1: 相对限定 template-id 先在包围命名空间链上
        // 解析成绝对链。类型位置与表达式位置共用 `TemplateRegistry` 那一份真源
        // (D170) —— 否则 `detail::less_op<It>` 写在局部变量类型上得到
        // `__dcc_template_detail_less_op_...`、写在临时量构造上得到
        // `std::detail::...` 那枚, 两枚身份 (实测 GCC `gcc/text-art/ruler.cc`)。
        // 类型位置的命名空间语境来自**引用点** (`InstPoint::ns`, 由外向内的链),
        // 不是 `fn_lookup_ns` —— 后者只在走查函数体时置位, 收集器排队处理时不带它。
        let ns_chain = self
            .point
            .ns
            .iter()
            .map(|(n, _)| n.as_str())
            .collect::<Vec<_>>()
            .join("::");
        let ns = if ns_chain.is_empty() {
            None
        } else {
            Some(ns_chain.as_str())
        };
        let qualified = self
            .reg
            .qualify_relative_name(name, ns)
            .unwrap_or_else(|| name.to_string());
        // 名字先归一: `vector<int>` 与 `std::vector<int>` 是同一个类型, 必须得到
        // 同一个实例名与同一个去重 key (否则同一个类体会被发两次)。
        let canon = self.reg.canonical_name(&qualified);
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
                        if dbg_deps() {
                            let (ck, cn) = decl_kind_name(&self.out[cur].2);
                            let (k, nm) = decl_kind_name(&self.out[idx].2);
                            eprintln!(
                                "[tpl] pend-site=dedup-cap cur=#{} {} {} new=#{} {} {}",
                                cur, ck, cn, idx, k, nm
                            );
                        }
                        self.pending.push(idx);
                    }
                }
            }
            return;
        }
        // D321: 最后一道资源闸 —— 实例名的**嵌套层数**撞上限就停手并如实报出失控构造,
        // 不许继续申请 (继续 = 无界内存 = 整机 OOM, 实测 D321 现场 rc=137 且 stderr 全空)。
        // 限额取解析期那条嵌套深度的同一个数 (见 `template_depth` 模块的 WHY: 两处阈值
        // 各自漂移时, 决定内存的总是较松的那一处)。这条闸**不是** D321 的修法本体:
        // 修好「实参含体重铸名 ⇒ 只要布局」那条规则后, `vec.h` 一族最深只到 3 层,
        // 距 900 差两个数量级, 正常源码根本走不到这里 (实测见 d321_* 单测)。
        let inst_name = crate::cpp::template::instantiated_class_name(name, args);
        let depth = crate::cpp::template::instance_name_depth(&inst_name);
        let max_depth = crate::cpp::template_depth::MAX_TEMPLATE_DEPTH;
        if depth > max_depth {
            if self.resource_limit.is_none() {
                self.resource_limit = Some(crate::cpp::template_depth::instantiation_depth_error_msg(
                    depth, &inst_name,
                ));
            }
            return;
        }
        // 第二面：同一模板的**平铺编号**递归链。`instance_name_depth` 只量实例名里
        // 的前缀层数，`deep<0> -> deep<1> -> …` 每层名字都只有一个前缀，旧闸量不到；
        // 但每层都是该模板的一枚新特化，特化数就是链长的保守上界。
        let count = self.class_inst_counts.entry(name.to_string()).or_insert(0);
        *count += 1;
        if *count > max_depth {
            if self.resource_limit.is_none() {
                self.resource_limit = Some(crate::cpp::template_depth::instantiation_depth_error_msg(
                    *count, &inst_name,
                ));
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
            if std::env::var_os("DCC_CONV_TRACE").is_some() && name.contains("unique_ptr") {
                if let CppDecl::Class(cd) = &inst {
                    for m in &cd.members {
                        if let CppDecl::MemberFn { name: n, ret, .. } = m {
                            if name.contains("unique_ptr") {
                                eprintln!(
                                    "[inst-member] {name} <{:?}> :: {n} -> {:?}",
                                    args, ret
                                );
                            }
                        }
                    }
                }
            }
            // D321 [temp.inst]/2: 实参表里出现「别的名义下的实例成员体重铸名」时, 这枚
            // 实例只是**布局**被要求 (`sizeof (vec_embedded)` 那一类), 它的成员体在真实
            // C++ 里不会被实例化 —— 通向那些体的唯一使用点, 正是眼下正在走的这一枚体。
            // 继续展开就会自增殖: 新实例重铸自己的 `U′′`, `U′′` 又作实参要下一枚。
            // 判据/落账的唯一来源是 [`TplResolver::minted_body_local_types`]。
            let layout_only = self.request_hit_minted_local_type(args);
            if layout_only && std::env::var("DCC_TPL_DEBUG").is_ok() {
                eprintln!("[tpl] d321 layout-only instance {} (实参含体重铸的块作用域类型)", inst_name);
            }
            let inst = if layout_only {
                strip_instance_member_bodies(inst)
            } else {
                inst
            };
            let mut inst = inst;
            // D1079 [temp.type]/1: 把「书写形态的实例键 → 登记端铸出的实例类名」记下来,
            // 查找端 (`class_owner_of`) 拿书写形态算出的那一枚查不到时, 按这张表改用
            // 登记端那一枚 —— 同一个类型只留一份实体 ([temp.type]/1: 同一个特化)。
            //
            // 键用**书写形态**: 查找端手里的实参表正是这一份 (裸类名 `style`),
            // 而实例类名是按**规范形态**铸的 (裸类名归一到唯一的命名空间限定名
            // `text_art::style`, 见 D204 的 `canonical_type_arg_name`)。
            if let CppDecl::Class(cc) = &inst {
                self.env.inst_owner.insert(
                    TemplateRegistry::key_for(&raw_name, &raw_args),
                    cc.name.clone(),
                );
            }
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
            // D616: 实例体也是**书写点** —— 它的成员模板刚刚以实例名为前缀登记
            // (`{实例}::Box`), 而体里写的是裸名 (`Box<4>`)。这里用与源声明同一条
            // 走查 (`q_decl` 按 `c.name` 交出包围类) 把名字补到节点上, 于是
            // 后续引用收集 / `replace_template_types_in_expr` / sema 三侧读到同一份
            // 文本, 不会退到 `canonical_name` 的「TU 唯一非空前缀」按无关类归一
            // (修前实测: 无关的 `Other::Box` 在场时静默读 4000)。
            if let CppDecl::Class(c) = &inst {
                if is_instance_class_name(&c.name) {
                    let scope = QScope {
                        class: None,
                        path: self.reg.declared_scope_path(&c.name.clone()),
                    };
                    q_decl(&mut inst, &scope, &self.reg);
                }
            }
            // D376: 实例类的定义命名空间 —— 成员体里的未限定名按它查找
            // (与函数实例同一条映射, 键前缀不同不会撞)。
            if let Some(ns) = self.reg.instance_outer_ns(&inst_name) {
                self.fn_inst_outer_ns.insert(inst_name.clone(), ns);
            }
            let point = self.inst_point(anchor);
            // D307: 请求来自类实例的成员体 ⇒ 走反向边 (包围类在前)。
            self.body_derived = self.class_request_from_body();
            let out_idx = self.push_out(point.clone(), inst.clone());
            // D451: 实参点名了别枚实例的嵌套类 ⇒ 包围类是本项的被依赖者。
            self.note_nested_entity_deps(out_idx, args);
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
        if std::env::var_os("DCC_TPL_DEBUG").is_some()
            && key.contains("poly_int")
            && (name.contains("lts_p")
                || name.contains("get_binary_precision")
                || name.contains("eq_p")
                || name.contains("operator"))
        {
            let who = self
                .current_out
                .and_then(|i| self.out.get(i))
                .map(|o| decl_kind_name(&o.2))
                .unwrap_or(("src", String::new()));
            eprintln!(
                "[tpl] req fn `{}` from item#{:?} {} `{}` top={}",
                key, self.current_out, who.0, who.1, self.point.top
            );
        }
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
        // D321: 与 `instantiate_class_ref` 里那条资源闸同一判据、同一限额 —— 函数实例的
        // key 也是把实参的 `type_key` 拼出来的 (`__dcc_tplfn_…_p_char`), 自增殖形状在
        // 函数侧同样能一层层长下去, 只闸类侧等于留了第二条无界的路。
        let fn_depth = crate::cpp::template::instance_name_depth(&key);
        if fn_depth > crate::cpp::template_depth::MAX_TEMPLATE_DEPTH {
            if self.resource_limit.is_none() {
                self.resource_limit = Some(
                    crate::cpp::template_depth::instantiation_depth_error_msg(fn_depth, &key),
                );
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
            // D374: 记下实例体的名字查找语境 (见 `fn_inst_ns`)。`name` 是规范名,
            // 前缀就是模板定义所在的作用域 (`wi::lts_p` 的体在 `wi` 里看不到全局
            // 裸名); 类作用域前缀 (`va_heap::reserve`) 同样是合法的第一站。
            let c_name = tplfn_c_name(name, idx, args);
            // D440: 函数实例体的依赖上界 = 源模板形参名 (见 `ctx_dep_params`)。
            //
            // D1094: 这个上界要**扣掉已被代入闭合**的形参 —— 尤其是**同名代入**。
            //
            // 实测复现 (GCC `gcc/sort.cc`): 第 50 行 `struct sort_ctx { … }` 与第 197 行
            // `template<typename sort_ctx> static void mergesort (char *in, sort_ctx *c,
            // size_t n, char *out, char *tmp)` 的**形参名逐字同名**。`gcc_qsort` (普通
            // 函数) 里 `sort_ctx c = {…}; mergesort (base, &c, n, base, (char *)buf);`
            // 推出的实例是 `mergesort<sort_ctx>` —— 这里的 `sort_ctx` 指**那个 struct**。
            //
            // 代入之后, 该实例体里所有 `sort_ctx` 字面量都指那个 struct (不再是形参),
            // 于是体里的 `netsort (in, c)` 推出的实参类型 `sort_ctx` 是**具体类型**,
            // 应当照旧单态化出 `netsort<sort_ctx>`。
            //
            // 修前这一格用的是**源模板形参名的全集** ⇒ `sort_ctx` 落在依赖上界里 ⇒
            // 那次调用被判成"实参还是形参" ⇒ **不**单态化 ⇒ 名字原样留给 sema ⇒
            // `undeclared identifier: netsort (使用点: __dcc_tplfn_mergesort_64_sort_ctx)`
            // (TU `sort` 的首错)。
            //
            // 判据 (单一真源): 形参 `p` 被实参**同名代入** (实参的类型键逐字 == `p`)
            // ⇒ 该形参在实例体里**已闭合** —— 它的每次出现都指那个具体类型 ⇒ 不得再
            // 算成依赖形参。代入到**别的**名字 (`sort_ctx` ← `struct sort_r_ctx`) 时
            // 形参名在实例体里已经不出现, 留着它只是无害的上界 (故不改)。
            let dep: HashSet<String> = {
                let pnames = &self.reg.templates[idx].param_names;
                let mut out = HashSet::with_capacity(pnames.len());
                for (i, p) in pnames.iter().enumerate() {
                    let closed = args
                        .get(i)
                        .map(|a| crate::cpp::template::type_key(a) == *p)
                        .unwrap_or(false);
                    if !closed {
                        out.insert(p.clone());
                    }
                }
                out
            };
            self.fn_inst_dep.insert(c_name.clone(), dep);
            if let Some(pos) = name.rfind("::") {
                let owner = name[..pos].to_string();
                // D376: 成员模板的登记前缀是实例类名, 命名空间要从主模板规范名反查。
                if let Some(ns) = self.reg.instance_outer_ns(&owner) {
                    self.fn_inst_outer_ns.insert(c_name.clone(), ns);
                }
                self.fn_inst_ns.insert(c_name, owner);
            }
            let mut renamed = rename_tpl_fn_inst(&inst, name, idx, args);
            // D616 [temp.arg.nontype]/1: 函数模板的实例体来自**实例化前的登记副本**,
            // 体里相对限定拼写 (`Box<Shadow::v>`) 的非类型实参逐字未折。书写点就是
            // 模板的**声明作用域** (`name` 的前缀, 与 D374 那段 `fn_inst_ns` 同一坐标)
            // —— 不折的话, 两个命名空间模板体里的同一拼写会并进同一枚链尾实例,
            // 后写者读前者的值 (实测 g++ `3 5` / dcc `3 3`, [temp.type]/1 的值才是身份)。
            if let CppDecl::FreeFn { .. } = &renamed {
                let path = match name.rsplit_once("::") {
                    Some((owner, _)) if !owner.is_empty() => {
                        Some(self.reg.declared_scope_path(owner).unwrap_or_else(|| owner.to_string()))
                    },
                    _ => Some(String::new()),
                };
                q_decl(&mut renamed, &QScope { class: None, path }, &self.reg);
            }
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
            // D(sp): 记一条「调用者 → 被调函数实例」的依赖边。`finalize_out` 的
            // `emit_order` 是**后序** (被依赖者在前), 同锚点桶内又按 `(eff, 类优先,
            // 后序位置)` 排 —— 有这条边, 定义才可能排到调用点之前。没有它时定义按
            // `out` 产生顺序落在调用者之后, sema 单遍登记于是报
            // `undeclared identifier: __dcc_tplfn_…` (实测 spellcheck.cc 的
            // `wi::get_binary_precision_163_…` 调用
            // `int_traits<…>::get_binary_precision_749_…`)。
            // 只在定义**确实**会落到请求点之后 (或定义锚点未知、POI 只能退回使用点,
            // 此时同锚点桶内只能靠后序定位) 时记: 定义本来就在前的调用不添边,
            // 免得给整张实例化图平白多出一批回边。
            let def_after_use = anchor == usize::MAX
                || (point.top, point.ns.first().map(|(_, l)| *l))
                    > (self.point.top, self.point.ns.first().map(|(_, l)| *l));
            if def_after_use {
                if let Some(cur) = self.current_out {
                    if cur != out_idx && !self.deps[cur].contains(&out_idx) {
                        self.deps[cur].push(out_idx);
                    }
                }
            }
            // D451: 函数实例的实参同样可能点名别枚实例的嵌套类 (`need_finalization_p<
            // hash_map<…>::hash_entry>` 就是语料里那一站的使用点) ⇒ 包围类先发射。
            self.note_nested_entity_deps(out_idx, args);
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
            // 判据是**位置** (定义确实排在本次请求点之后), 与请求点是不是类体无关:
            // 函数实例体里的调用点同样只需要声明 ([dcl.fct]/6 的完整性要求只在定义上)。
            // 只认 `in_class_ctx` 时, 实例体之间互调的落位差一格就漏前置声明, sema 于是
            // 报 `undeclared identifier: __dcc_tplfn_…` (实测 spellcheck.cc 的
            // `wi::get_binary_precision_163_…` 调用
            // `int_traits<…>::get_binary_precision_749_…`)。
            if def_after_use {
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

    /// D413 [temp.inst]/1 + [over.match.ctor]: 把一枚**构造函数模板**特化按具体的
    /// `CppDecl::Ctor` 物化出来，交回既有的「类外定义」那条路
    /// (`sema::build_out_of_line_ctor` → `build_constructor` → `info.constructors.push`)。
    ///
    /// 调用点**不改写**：sema 的转换构造候选表 (`select_converting_ctor`) 自己会选中它，
    /// 于是发射形状与用户手写的构造完全同形，不需要第二条决议 machinery。推导与实例化
    /// 都留在 MangleType 这一侧（`template::cxx_type_to_mangle` 会把 `Class` 折成
    /// `cls_<id>`、把依赖/别名折成 `__unknown__` —— 反方向是有损的，sema 侧无法推导），
    /// 与自由函数模板那一路同一分层。
    fn ensure_ctor_instance(&mut self, class_name: &str, arg_tys: &[MangleType]) {
        // D460 判据端: 这条路上每一处 `return` 都是**静默**的, 于是「使用点写了实参表、
        // 实体却没有」在诊断里读起来和「候选表压根没收成员模板构造」一模一样。
        // 只在 DCC_TPL_DEBUG 下发, 每个出口一个 `why=`, 让下一站能一眼分清是哪一段断的。
        let dbg = std::env::var("DCC_TPL_DEBUG").is_ok();
        if arg_tys.is_empty() {
            if dbg {
                eprintln!("[tpl] ctorwhy host={class_name} why=empty_args");
            }
            return;
        }
        if self.refs_body_local_type(arg_tys) {
            if dbg {
                eprintln!("[tpl] ctorwhy host={class_name} why=body_local_type args={arg_tys:?}");
            }
            return;
        }
        // 候选集与推导只在**这个类真有构造函数模板**时才走（没有就一次空表返回，
        // 与修前的行为逐字节相同）。
        let Some((idx, resolved)) = self.reg.deduce_for_ctor(class_name, arg_tys) else {
            if dbg {
                eprintln!(
                    "[tpl] ctorwhy host={class_name} why=deduce_none cands={} args={arg_tys:?}",
                    self.reg.ctor_candidates_of(class_name).len()
                );
            }
            return;
        };
        let name = format!("{class_name}::ctor");
        let canon = self.reg.canonical_name(&name);
        let name = canon.as_str();
        let folded = self.reg.fold_args(&resolved);
        let args = folded.as_slice();
        // 去重键复用函数实例那一条 `fn_inst_key`（键里带候选下标，构造模板与函数模板
        // 不可能同下标，故与既有函数实例共享 `seen_fn` 而不互相吞并）：同一枚特化被两个
        // 初始化点要求各发一次实体会撞上 sema 的 `redefinition of`，这条短路是必须的。
        let key = TemplateRegistry::fn_inst_key(idx, name, args);
        if !self.seen_fn.insert(key.clone()) {
            if dbg {
                eprintln!("[tpl] ctorwhy host={class_name} why=already_seen idx={idx}");
            }
            return;
        }
        let Some(inst) = self.reg.instantiate_fn_at(idx, name, args) else {
            if dbg {
                eprintln!("[tpl] ctorwhy host={class_name} why=instantiate_none idx={idx}");
            }
            return;
        };
        if !matches!(inst, CppDecl::Ctor { .. }) {
            if dbg {
                eprintln!("[tpl] ctorwhy host={class_name} why=not_ctor_shape idx={idx}");
            }
            return;
        }
        // 类内定义 = 模糊链接 ([inline]/1)。合成出来的特化同一个身份：两个 TU 各自
        // 包含同一枚头文件时必须可合并，否则宿主链接报 `multiple definition`。
        // D413 第③片: 这里原先还无条件 `body.is_decl = false` —— 那是把「只有声明的
        // 成员模板构造」**折成**「有体」，于是类外定义并不进来时产出一枚空体转换构造:
        // 实测 `template <class S> struct gw { S s; gw() {} template <class T> gw (const T &x); };`
        // + 类外定义时，`gw<st> xi (x);` 静默交出 `xi()` 的值 (g++ `1` / dcc `0`，
        // 编译链接全绿)。类外定义现在由 parser 的 `detach_out_of_class_member` 并回
        // 类体 (取到的就是带体的那一份)，而**真的没有定义**时保持声明身份 ——
        // 调用照发、由链接期如实报 `undefined reference`，与 g++ 对「声明了却没定义」
        // 的口径一致，而不是由编译器自己编一枚会写错值的构造出来。
        let mut inst = inst;
        if let CppDecl::Ctor { is_inline, is_ctor_template, .. } = &mut inst {
            *is_inline = true;
            // D438: 能走到这里 (成员模板构造的一条特化) 就说明这一枚构造是**代出来的模板
            // 特化**, 不是源码里写死的非模板构造。落一位旗, 让 sema 的拷贝/移动身份判据
            // ([class.copy.ctor]/1: 拷贝构造必是非模板) 读得到它。
            *is_ctor_template = true;
        }
        if std::env::var("DCC_TPL_DEBUG").is_ok() {
            eprintln!("[tpl] ctorinst {name} args={args:?} idx={idx}");
        }
        // D413: 特化的**体**也要走过一遍 —— `: s(x)` 这样的 mem-initializer 是下一层
        // 构造请求点（`S::ctor<int>`），不发这一跳就只物化最外层那一枚，链接期
        // 死在 `undefined reference to 'S_ctor_complete'`（实测 `h.cpp` 那一形）。
        // 走它必须在落位之前：`decl` 按 `&mut` 重写表达式，重写后的那份才是要注入的那份。
        self.decl(&mut inst);
        if let Ok(f) = std::env::var("DCC_TPL_BODY") {
            if f.split(',').any(|p| !p.is_empty() && name.contains(p)) {
                eprintln!("[tpl-ctor-body] {name} {:#?}", inst);
            }
        }
        if self.inject_ctor_member(class_name, &inst) {
            return;
        }
        let anchor = self.reg.anchor_of(name);
        let point = self.fn_inst_point(anchor);
        let out_idx = self.push_out(point, inst);
        self.fn_slot.insert(key, out_idx);
    }

    /// 收集表达式子树里「类型写在 cast 位」的构造需求 (`T(x)`)。
    /// 只下钻 `Cast` 与 `Ternary`: 其余形状沿用既有各圈的口径, 不另开一套遍历。
    fn collect_class_casts_in_expr<'e>(
        e: &'e CppExpr,
        out: &mut Vec<(&'e MangleType, &'e CppExpr)>,
    ) {
        match e {
            CppExpr::Cast(t, inner) => {
                if matches!(
                    t,
                    MangleType::Class(_)
                        | MangleType::Template { .. }
                        | MangleType::TplMember { .. }
                ) {
                    out.push((t, inner.as_ref()));
                }
                Self::collect_class_casts_in_expr(inner.as_ref(), out);
            },
            CppExpr::Ternary { cond, then, els } => {
                Self::collect_class_casts_in_expr(cond.as_ref(), out);
                Self::collect_class_casts_in_expr(then.as_ref(), out);
                Self::collect_class_casts_in_expr(els.as_ref(), out);
            },
            _ => {},
        }
    }

    /// D413: 一条「类对象 ← 初始化式」的声明，若目标类带着可用的构造函数模板，就把
    /// 这一枚特化物化出来。形状上三处收窄，每一处都是一条**不同的轴**：
    ///   * 目标必须是具名类（`MangleType::Class`）；
    ///   * **单枚**实参且它**就是被构造的那枚类** ⇒ 放过。那一形走的是拷贝/移动那条轴
    ///     （`D137`/`D429`），混进来等于给拷贝初始化开第二条候选路，且实测会炸：
    ///     `: slot(o)` 里 `o` 推出来是 `const cp&`，只判 `MangleType::Class` 时它被当成
    ///     非类实参 ⇒ 请求照发、`deduce_for_ctor` 推出 `T = cp`、物化的 `cp::ctor<cp>`
    ///     注进 `cp` 撞上它自己的拷贝构造，实测 `redefinition of 'cp'`（一条用户拷贝构造
    ///     + 一条 catch-all 成员模板构造的类，被任何一圈以**同类**左值初始化都炸在这一格）。
    ///     —— 但判据到 `D461` 为止是「同一枚类」，不是「一枚类」：实参是**另类类**时
    ///     要的正是转换构造（[dcl.init]/16 + [over.match.ctor]/2），上一版的一刀切把
    ///     `GW<tag> a(t);` 这类连带掐掉，语料 24 枚 TU 停在那条拒绝上。
    ///   * 多枚实参**不是**排除项：`S s(a, b)` 的构造就是从 `S` 的候选里以那两枚实参选的
    ///     ([over.match.funcs]/4)，列表形 `S s{a, b}` 与 `= {a, b}` 同理 ([dcl.init.list]/3)。
    fn ensure_ctor_for_init(&mut self, ty: &MangleType, init: &[CppExpr]) {
        let dbg = std::env::var("DCC_TPL_DEBUG").is_ok();
        let requests = self.ctor_request_of(ty, init);
        if requests.is_empty() {
            // D466 仪器: 这一圈从前有**三处静默退出**，而 `D461`/`D463` 两站的经验是
            // 「读数的缺失本身就是断点」—— 需求没登记时，sema 那边只会报
            // `conversion from '…' to non-scalar type …`，拿着那句无法区分
            // 「根本没人问」与「问了但推不出」。
            if dbg {
                eprintln!("[tpl] ctorwhy why=no_request_shape ty={ty:?} init_len={}", init.len());
            }
            return;
        }
        for (target, args) in &requests {
            self.register_ctor_request(ty, target, args);
        }
    }

    /// **一条构造需求的一圈**（宿主名集合、别名折叠、[class]/2 完整性请求、拷贝轴排除、
    /// 去重都只在这一份里）。两个入口：初始化式那一圈 [`Self::ensure_ctor_for_init`] 把
    /// [`Self::ctor_request_of`] 交回的清单逐条递进来；调用实参那一圈
    /// [`Self::request_call_arg_ctor_conversions`] 把「实参交进类形参」那一问递进来
    /// (`D475` 之前只有前者，后者自持一份 host 换算 ⇒ 同一判据两份，且缺拷贝轴排除)。
    /// `D470` 之前一圈只登记一条需求, 而 `T x = U(a);` 那种「初始化式自己
    /// 是一枚函数式转换」要问两条 —— 见 [`Self::ctor_request_of`] 的 `Call` 支。
    ///
    /// `ty` 只用于读数（`arg_type_unknown` 那一条），判据一律问 `target`。
    fn register_ctor_request(
        &mut self,
        ty: &MangleType,
        target: &MangleType,
        args: &[(&CppExpr, Option<MangleType>)],
    ) {
        let dbg = std::env::var("DCC_TPL_DEBUG").is_ok();
        let mut arg_tys: Vec<MangleType> = Vec::with_capacity(args.len());
        for (a, known) in args {
            // `D470`: 外层那一问的实参是 `U(a)` 整枚式子，它的类型由 callee 的**类型书写**
            // 定出 ([expr.type.conv]/1)，已由 [`Self::ctor_request_of`] 带在形状里 ——
            // `infer_call_arg_ty` 只会在函数返回类型表里查一个类型的名字，查不到就整条静默。
            let inferred = match known {
                Some(t) => Some(t.clone()),
                None => self.infer_call_arg_ty(a),
            };
            match inferred {
                // D465: 这里**不**折别名 —— 规范形只在 [`Self::request_ctor_demand`]
                // 那一个入口折一次（两处折就是两份算路）。下面的拷贝轴排除按**书写**名问，
                // 而书写名本来就在 `hosts` 里，不需要规范形。
                Some(t) => arg_tys.push(t),
                // 「有一枚实参的类型查不到」沿用 `resolve_ctor_symbol` 的保守口径：
                // 候选集不可信时不凭空造实体，也不凭空硬错。
                None => {
                    if dbg {
                        eprintln!(
                            "[tpl] ctorwhy host={:?} why=arg_type_unknown target={:?} expr={}",
                            ty,
                            target,
                            dbg_expr_head(a)
                        );
                    }
                    return;
                },
            }
        }
        // 宿主类按两个名字各问一遍：**实例键的声明名**（`register_instance_member_templates`
        // 登记实例成员模板的口径，也是类在声明流里的名字）与**书写名**（普通类、以及
        // 别名没折开的场合）。第一版只问书写名，`generic<storage> g = 5;` 因此照不到
        // 实例类下那枚构造模板；而书写名那一条对普通类 `storage` 正是唯一有效的一条。
        // D465: 声明类型自己也可以是别名 (`typedef P<long> Pl;`)，于是「书写名」之外还要问
        // **折开之后的那个名字** —— 成员模板登记在实例名下，只问书写名时那一族候选不在列。
        let folded_target = self.fold_class_alias(target);
        // D468 [class]/2: 构造点要求**目标类在这一格已经完整**。实例化请求在唯一一个
        // 构造请求判据里问，是因为「书写成一枚类模板特化」的目标可能从没经过收集器那一侧
        // —— 最要紧的一形就是合成出来的构造特化自己的体 (`gcc/wide-int.h:1189`
        // `WIDE_INT_REF_FOR (T) xi (x);`：那枚局部量的类型是代入之后才具体的)。
        // 未实例化的模板体不问：那一形的实参还没定，实例化产物要到代入之后再走这一圈
        // (与 `request_call_arg_ctor_conversions` 里 D374 那条同一判据、同一理由)。
        if !self.in_template_body {
            if let MangleType::Template { name, args } = &folded_target {
                let (n, a) = (name.clone(), args.clone());
                self.instantiate_class_ref(&n, &a);
            }
        }
        let mut hosts: Vec<String> = Vec::with_capacity(3);
        for t in [target.clone(), folded_target.clone()] {
            if let Some(h) = self.host_class_name(&t) {
                if !hosts.iter().any(|x| *x == h) {
                    hosts.push(h);
                }
            }
            match &t {
                MangleType::Class(n) => {
                    if !hosts.iter().any(|x| x == n) {
                        hosts.push(n.clone());
                    }
                },
                // 直接写 `generic<storage> g = 5;`（没有别名）时 `ty` 就是特化形。
                MangleType::Template { name, args } => {
                    let inst = self.reg.declared_instance_name(name, args);
                    if !hosts.contains(&inst) {
                        hosts.push(inst);
                    }
                },
                _ => {},
            }
        }
        if hosts.is_empty() {
            if dbg {
                eprintln!("[tpl] ctorwhy why=no_host target={target:?} args={arg_tys:?}");
            }
            return;
        }
        // D461: 排除的判据是「这一枚实参交进来走的是拷贝/移动那条轴」，不是「实参恰好是
        // 一枚类」。上一版按后者一刀切（`单枚实参 && 实参是类` ⇒ 一律放过），于是
        // `GW<tag> a(t);` / `PL c = x;` 这种「**另类类** → 类目标」要的**转换构造**
        // 也被当成拷贝放过：实测连一条 `ctorskip` 都不发 ⇒ 特化从未物化 ⇒ sema 那张
        // 候选表（只看类体里已登记的构造符号）里根本没有它，只能报
        // `no matching function …` 或 `conversion from 'tag' to non-scalar type …`
        // —— 后者就是 generator 今天 24 枚 TU 的共同首错。
        // 真正的拷贝轴判据是 [over.match.copy]/1「形参就是被构造的那枚类」，所以这里按
        // 刚算出的宿主名集合问**同一枚类**。`D438` 记的 `redefinition of 'cp'` 那格
        // （用户拷贝构造 + catch-all 成员模板构造，拿同类左值初始化）仍在排除面里：
        // `cp` 的左值剥掉引用层就是宿主名自己。
        if arg_tys.len() == 1 {
            let arg_names: Vec<String> = match peel_refs(arg_tys[0].clone()) {
                MangleType::Class(n) => vec![n],
                MangleType::Template { name, args } => {
                    let inst = self.reg.declared_instance_name(&name, &args);
                    vec![name, inst]
                },
                _ => Vec::new(),
            };
            if hosts.iter().any(|h| arg_names.contains(h)) {
                if dbg {
                    eprintln!(
                        "[tpl] ctorwhy why=copy_axis hosts={hosts:?} arg={:?}",
                        arg_tys[0]
                    );
                }
                return;
            }
        }
        for host in hosts {
            self.request_ctor_demand(&host, &arg_tys);
        }
    }

    /// D413/D374: 记一条「宿主类需要以 `arg_tys` 构造」的需求 (去重), 由
    /// [`Self::apply_ctor_demands`] 在全部实例类产出之后统一物化。
    fn request_ctor_demand(&mut self, host: &str, arg_tys: &[MangleType]) {
        if host.is_empty() || arg_tys.is_empty() {
            return;
        }
        // D465: 需求表里存的必须是**折开 typedef 别名之后**的类型。实参的书写类型可以
        // 是一个别名（`typedef P<long> Pl;`），而构造模板的形参模式写的是模板 id
        // （`poly_int (const poly_int<N, Ca> &)`，`gcc/poly-int.h:384`）——
        // `collect_bindings` 按形状配对，`Class("Pl")` 与 `Template{…}` 配不上，
        // 于是「候选明明在表里却一枚都代不出来」（实测
        // `[tpl] ctorapply host=__dcc_template_P_int args=[Class("Pl")] cands=1`
        // 紧跟一条 `why=deduce_none`，语料那一形是 generator 榜首 24 枚 TU 的
        // `conversion from 'poly_int_n1_long' to non-scalar type 'poly_int_n1_ushort' in return`）。
        // 折叠放在这**一个**入口而不是各圈：需求表因此只有一个规范形，去重也按规范形问。
        let folded: Vec<MangleType> = arg_tys.iter().map(|t| self.fold_class_alias(t)).collect();
        // D480: 委托链的**代价上界**。`D495` 那条排序让「tag 已经就位」的链有了基例
        // (`(full, cs...)` 的体不再加 tag)，但**没有基例的那一族**今天仍然成串增殖：
        // 类里缺一枚能被选中的 tag 构造时，需求回落到 catch-all，而 catch-all 的体
        // **又把 tag 加回实参表** ⇒ 每轮实参表更长、`fn_inst_key` 每轮都新，
        // `seen_fn` 与这一圈的 `(宿主, 实参表)` 去重**都挡不住**
        // (实测 `H<1,int> a (7)`：`Cs = {full, int, full, int, …}` 一路到 7600+，
        //  60 s 不收敛；g++ 同一形是 `recursively required … 实例深度超过上限` 的**硬错**)。
        // 闸的度量选**实参表长度**：委托链每走一跳就至少多一枚实参，所以它正是那条递归
        // 深度的直接代理；阈值取 `template_depth` 那**同一个数**、消息取那**同一条**
        // (`D321` 立的规矩：两处阈值各自漂移时，决定内存的总是较松的那一处)。
        if folded.len() as u32 > crate::cpp::template_depth::MAX_TEMPLATE_DEPTH {
            if self.resource_limit.is_none() {
                self.resource_limit = Some(
                    crate::cpp::template_depth::instantiation_depth_error_msg(
                        folded.len() as u32,
                        &format!("{host}::ctor"),
                    ),
                );
            }
            if std::env::var("DCC_TPL_DEBUG").is_ok() {
                eprintln!(
                    "[tpl] ctorwhy host={host} why=depth_bound args={}",
                    folded.len()
                );
            }
            return;
        }
        if self
            .ctor_demands
            .iter()
            .any(|(h, a)| h == host && a == &folded)
        {
            return;
        }
        self.ctor_demands.push((host.to_string(), folded));
    }

    /// D465: 折开类型里出现的**别名类名**（只折 `Class` 叶；引用/指针层原样留着，
    /// 因为引用层是形参表的一部分，不是别名的一部分）。真源是环境表那一张
    /// `TplEnv::typedefs` + [`TplEnv::fold_typedef`]（D285 立的），这里只补
    /// 「带层遍历」这一件事，不另拼一套别名表。
    fn fold_class_alias(&self, t: &MangleType) -> MangleType {
        match t {
            MangleType::Reference { to_cv, to } => MangleType::Reference {
                to_cv: *to_cv,
                to: Box::new(self.fold_class_alias(to)),
            },
            MangleType::RvalueReference { to_cv, to } => MangleType::RvalueReference {
                to_cv: *to_cv,
                to: Box::new(self.fold_class_alias(to)),
            },
            other => self.env.fold_typedef(other),
        }
    }

    /// D374 [over.match.ctor]/2 + [temp.inst]/1: 调用实参交进**类形参**时的隐式
    /// 转换。若那枚转换构造来自**构造模板**, 它的特化必须在使用点之前物化 ——
    /// sema 的 `select_converting_ctor` 只看类体里已登记的构造符号。
    ///
    /// 实测现场 `gcc/machmode.h:912` 的
    /// `dyn_cast <scalar_float_mode> (mode_for_size (size, …))`: `mode_for_size`
    /// 的形参是 `poly_uint64`, 实参 `size` 是 `unsigned int`, 转换来自
    /// `poly_int<N,C>` 的 `template<typename... Cs> poly_int (const Cs &...)`。
    /// 不预先代出这一枚特化, sema 只能报
    /// `conversion from 'unsigned int' to non-scalar type '__dcc_template_poly_int…'`。
    ///
    /// `D475` 把同一形另一档也接进来: 实参**自己也是类** (`poly_uint16` 交进
    /// `poly_uint64` 形参, 语料 `gcc/rtl.h:2461` 的 `subreg_lsb_1`, 榜首 **18** 枚 TU)。
    /// 本圈因此不再持有「登记需求」这件事的任何一份判据 —— 宿主名集合、别名折叠、
    /// [class]/2 的完整性请求、拷贝轴排除、去重全在 [`Self::register_ctor_request`] 那
    /// 一份里，与初始化那一圈同源 (从前这里自己算 host + 直接 `request_ctor_demand`，
    /// 于是同一条判据有两份，而第二份**没有**拷贝轴排除)。
    ///
    /// 判据取**唯一签名**: 这里的 native 走查没有完整 [over.match] 表, 多枚同元数
    /// 重载时替每一枚都造特化会实例化出调用点不会选的体 (那些体可能本身不合法),
    /// 所以只有这一问有唯一答案才动手; 判不出就原样交回 sema 按既有口径处理。
    ///
    /// 实参类型由 [`Self::infer_call_arg_ty`] 定出后再按**当前类链**折成员别名，这一形
    /// 是初始化那一圈没有的 (形参表是函数自己的，不看声明所在类的成员别名)，折完以
    /// `Some` 交进共用那一圈，不让它再算第二遍。
    fn request_call_arg_ctor_conversions(&mut self, f: &CppExpr, args: &[CppExpr]) {
        let name = match f {
            CppExpr::Ident(n) => n.clone(),
            CppExpr::QualifiedAccess(path, n) if !path.is_empty() => {
                format!("{}::{}", path.join("::"), n)
            },
            _ => return,
        };
        let Some(sigs) = self.env.fn_params.get(&name).cloned() else {
            return;
        };
        let mut matching = sigs.iter().filter(|p| p.len() == args.len());
        let Some(params) = matching.next().cloned() else {
            return;
        };
        if matching.next().is_some() {
            return;
        }
        let alias_scope = self.current_class_chain();
        for (arg, pty) in args.iter().zip(params.iter()) {
            let Some(aty) = self.infer_call_arg_ty(arg) else {
                continue;
            };
            let aty = self.resolve_member_aliases(&aty, &alias_scope, ALIAS_RESOLVE_DEPTH);
            // D475: 这一圈从前按「实参**是不是**类」一刀切不开火 (`D375` 收窄过一次，
            // `D461` 在初始化那一圈已经把这条判据换掉过)。真正的排除面是**拷贝轴** ——
            // [over.match.copy]/1「形参就是被构造的那枚类」，按宿主名集合问，而那一条
            // 判据连同宿主名集合、别名折叠、[class]/2 的完整性请求都在
            // [`Self::register_ctor_request`] 里已经有一份。
            if self.any_arg_dependent(std::slice::from_ref(&aty), &alias_scope) {
                continue;
            }
            let target = self.reg.fold_args(&[peel_refs(pty.clone())])[0].clone();
            if self.any_arg_dependent(std::slice::from_ref(&target), &alias_scope) {
                continue;
            }
            self.register_ctor_request(&target, &target, &[(&*arg, Some(aty))]);
        }
    }

    /// D413: 从一条初始化式里读出**它做的那次构造** —— 目标类型 + 构造实参表。
    ///
    /// 这一句必须只有一份，因为「初始化一个类对象」的书写形状不止一种，而它们是同一次
    /// 构造 ([dcl.init]/16)。此前判据只看整枚初始化式**自己的类型**，于是三种写法
    /// 整族不问（实测四形连请求都不发，而语义上同轴的两形一直是好的）：
    ///   * `S s(4);` / `S s(x);` —— init 是 `Call(Ident("S"), …)`，整枚的类型是 `S` ⇒
    ///     被「实参是类」那条排除当成拷贝轴放过；`S s = 4;` 同轴却过得去；
    ///   * `S s{x};` —— init 是 `TypedInitList`（自带类型），同上；`S s = {x};` 过得去；
    ///   * `new S(x)` / `S* p = new S(x);` —— 声明类型是 `S*`，宿主换算直接查不到类。
    /// 另两形由本函数一次覆盖：`return S(x);` 走 `Call` 臂（实测它原先 **rc=0 交 0**，
    /// 是四形里最坏的一枚 —— 静默错值），`S s = S(4);` 走同一臂。
    ///
    /// `Call` 的 callee 是不是类型名，这里**不另立一份判据**：本函数只把它当成「目标类型
    /// 的另一种书写」交回同一条宿主换算，普通函数调用 `f(x)` 因此得到 `f` 这个宿主，
    /// 而 `f::ctor` 没有候选 ⇒ `apply_ctor_demands` 原样跳过（与既有各圈同一口径）。
    ///
    /// 交回的是**一个清单**而不是**一条**：`T x = U(a);` 里 `U(a)` 按 [expr.type.conv]/1
    /// 造一枚 `U` 的 prvalue，而那次初始化按 [dcl.init]/3 + [dcl.init]/16 问的是
    /// 「用这枚 `U` 造 `T`」—— 两问不同轴，两条都要登记。`D470` 之前 `Call` 支把声明目标
    /// **换掉**成 callee 的类型，于是第二问从来没发出过：实测
    /// `poly<1, gw<storage> > to_poly (...) { return rtx_mode_t (x, mode); }`
    /// （`gcc/rtl.h:2388-2398` 的减形）只有 `ctorskip host=rtx_mode_t args=[…,*rtx_def…]`
    /// 一条，`…_poly_n1_t_gw_storage` 那条候选表停在 `table=2` ⇒ 变参构造不进候选 ⇒
    /// `conversion from '…pair…' to non-scalar type '…poly…' in return`
    /// （generator 榜首 **18** 枚 TU 的共同首错）。同一枚类的两条会并成一条（下面按
    /// 折开别名之后的类型判），所以 `S s(4)` / `S s = S(4)` 这些既有形一条不多问。
    fn ctor_request_of<'r>(
        &self,
        ty: &'r MangleType,
        init: &'r [CppExpr],
    ) -> Vec<(MangleType, Vec<(&'r CppExpr, Option<MangleType>)>)> {
        // 一圈问句的**入口口径**：写成一串实参的地方（mem-initializer、`new`）就按那串问；
        // 只有一枚初始化式的对方（声明的 `= e`、`return e`）里，那枚式子自己也可能带着一份
        // 实参表（`S s(4)` / `S s{4}` / `new S(4)`），所以下面还要再拆一层。
        if init.len() != 1 {
            return if init.is_empty() {
                Vec::new()
            } else {
                vec![(ty.clone(), init.iter().map(|e| (e, None)).collect())]
            };
        }
        match &init[0] {
            // 列表初始化：子句表**就是**构造实参表 ([dcl.init.list]/3)。这里不再按「一枚才问」
            // 收窄 —— 聚合那条支路 ([dcl.init.aggr]/1) 要求类没有用户提供的构造，而一枚
            // 成员模板构造就是用户提供的，于是「这一族有构造模板」与「它是聚合」互斥：查空
            // 由 `apply_ctor_demands` 那一句负责，纯聚合 (`Ag a = {1, 2};`) 因此原样不进这一圈。
            CppExpr::InitList(items) if !items.is_empty() => {
                vec![(ty.clone(), items.iter().map(|e| (e, None)).collect())]
            },
            // `S s{a, b}`：实参表就是那几枚子句，目标是列表自己带的类型。
            CppExpr::TypedInitList { ty: t, elems } => {
                vec![(t.clone(), elems.iter().map(|e| (e, None)).collect())]
            },
            // `new S(a…)`：被构造的是 `S`，不是声明出来的 `S*` ([expr.new]/3)。
            CppExpr::New(name, args) => {
                vec![(MangleType::Class(name.clone()), args.iter().map(|e| (e, None)).collect())]
            },
            // 带括号的直接初始化 / 函数式转换 / 临时量构造：callee 写的是**类型**。
            CppExpr::Call(callee, args) => match self.callee_written_type(callee) {
                Some(t) => {
                    let inner = (t.clone(), args.iter().map(|e| (e, None)).collect());
                    // 外层那一问：`U(a)` 交回的是**一枚 U 的 prvalue** ([expr.type.conv]/1)，
                    // 而声明目标是 `T` ⇒ 这一次初始化要的是「以那枚 U 造 T」
                    // ([dcl.init]/3 + [dcl.init]/16)。实参的类型由**形状**直接定出，不再
                    // 走一遍 `infer_call_arg_ty`：那个名字是类型名而不是函数名，推不出。
                    // 同一枚类（折开别名之后）不许问第二条 —— 那一形是拷贝轴 ([over.match.copy]/1)，
                    // 也是 `D438` 那个 `redefinition of 'cp'` 的现场。
                    let folded_ty = self.fold_class_alias(ty);
                    let folded_callee = self.fold_class_alias(&t);
                    let outer_asked = matches!(
                        folded_ty,
                        MangleType::Class(_) | MangleType::Template { .. }
                    ) && folded_ty != folded_callee;
                    let mut out = vec![inner];
                    if outer_asked {
                        out.push((ty.clone(), vec![(&init[0], Some(folded_callee))]));
                    }
                    out
                },
                // 普通函数调用（成员函数指针等认不出 callee 的也走这一支）：初始化式
                // 整枚是返回值，目标仍是声明类型 —— 与既有各圈同一问。
                None => vec![(ty.clone(), vec![(&init[0], None)])],
            },
            other => {
                // 函数式转换 `T(x)` 在 parser 里编码成 `Cast(T, x)`; 它还会埋在条件
                // 表达式的某一支里 (`gcc/wide-int.h:2569` 的 `wi::abs`:
                // `return neg_p (x) ? neg (x) : WI_UNARY_RESULT (T) (x);`)。上面各臂
                // 只认初始化式的**顶层形状**, 这一枚成员模板构造便永远等不到物化:
                // sema 的候选表只剩默认/拷贝构造, 报 `invalid initialization of
                // reference of type 'const … &' from …`。沿子树补发这些形状。
                let mut result = vec![(ty.clone(), vec![(other, None)])];
                let mut casts: Vec<(&MangleType, &CppExpr)> = Vec::new();
                Self::collect_class_casts_in_expr(other, &mut casts);
                for (t, a) in casts {
                    result.push((t.clone(), vec![(a, None)]));
                }
                result
            },
        }
    }

    /// callee 那一端的**类型书写**（`S` / `pi<1, ushort>` / `ns::S`）—— 交回同一条宿主换算，
    /// 不在这里判「它到底是不是类型」。识别不了（成员函数指针调用等）就交回 `None`。
    ///
    /// D466 [expr.type.conv]/1: 函数式记法的 callee **必须是一枚类型名**；名字写在调用位
    /// 却是函数时（`make(x)`，以及 BinOp 前置改写产出的 `__dcc_tplfn_operatorml_2_long(a, 8)`）
    /// 这就是一次普通调用，初始化式是它的**返回值**（[dcl.init]/3），于是整枚式子当一枚实参
    /// 交回上面 `ctor_request_of` 的 `None` 支。修前这里对任何 `Ident` 一律交回
    /// `Class(名字)`：`return a * 8;` 那一圈问的是宿主 `__dcc_tplfn_operatorml_2_long` 的构造
    /// （实测 `ctorskip host=__dcc_tplfn_operatorml_2_long args=[Reference{…P_long}, Int] cands=0`），
    /// 返回类型 `Ps` 那一问从未发出 ⇒ generator 榜首 24 枚 TU 停在
    /// `conversion from '…poly_int_n1_long' to non-scalar type '…poly_int_n1_ushort' in return`。
    fn callee_written_type(&self, callee: &CppExpr) -> Option<MangleType> {
        match callee {
            CppExpr::Ident(n) | CppExpr::QualifiedAccess(_, n) => {
                if self.callee_names_a_fn(n) {
                    return None;
                }
                Some(MangleType::Class(n.clone()))
            },
            CppExpr::TemplateIdent { name, args, .. } => {
                // 显式实参表的 callee 同理：`f<int>(x)` 是函数模板调用，
                // `pi<1, ushort>(x)` 才是类型书写 —— 同一问句，同一个真源。
                if self.callee_names_a_fn(name) {
                    return None;
                }
                Some(MangleType::Template {
                    name: name.clone(),
                    args: args.clone(),
                })
            },
            // D480 (a)：[expr.type.conv]/1 的第二形 —— callee 是**依赖的类型成员**
            // (`typename poly_int_fullness<sizeof... (Cs) >= N>::type ()`)。展开只问
            // D209/D212 那一份真源 [`called_type_member_name`]（归一 template-id →
            // `resolve_type_chain` → 目标自身是模板再折一层），不在这里第二条路拼类名。
            CppExpr::TplStaticAccess { .. } => called_type_member_name(callee, &self.reg),
            _ => None,
        }
    }

    /// D466: 「这个名字在调用位是不是函数」—— 只汇总既有的三处真源，不另建第四张表：
    /// 单态化产出的实例符号名（`__dcc_tplfn_…`，由构造就是函数）、种子表里的非模板函数名
    /// ([`TplEnv::plain_fns`]，D374)、注册表里「只由函数模板承载」的那个名字
    /// ([`TemplateRegistry::only_fn_templates_named`]，M51 —— 它同时否掉了同名的类模板)。
    ///
    /// 为什么**否定面**够用而不必再正面证明「它是类型」：同一声明域里类名与函数名不可能
    /// 同名（重新定义），所以「已知函数」足以否定 [expr.type.conv]/1 的那个位置。反过来，
    /// 三张表都没登记的名字仍按原口径交回类型那一支 —— 查空由 `apply_ctor_demands` 那句
    /// `ctorskip` 负责，不在这里新增一条会静默少发需求的判据。
    fn callee_names_a_fn(&self, name: &str) -> bool {
        if name.starts_with("__dcc_tplfn_") {
            return true;
        }
        // 限定书写的末段才是声明名 (`ns::make` 的种子键是 `make`，`ns::make` 也另存一份)；
        // `QualifiedAccess` 交过来的已经是末段，这里再剥一次只为 `Ident("ns::make")` 那一形。
        let short = name.rsplit("::").next().unwrap_or(name);
        self.env.plain_fns.contains(name)
            || self.env.plain_fns.contains(short)
            || self.reg.only_fn_templates_named(short)
    }

    /// D413: 结算走查期间攒下的构造模板需求。放在**全部实例类产出之后**（
    /// `finalize_out` 之前）：宿主类是实例时，那枚 `{实例名}::ctor` 的成员模板要到
    /// `register_instance_member_templates` 才进注册表，而它在源流里排在请求点之后
    /// （实测 `__dcc_template_generic_storage` 于 `main` 之后 emit），当场查表必空。
    fn apply_ctor_demands(&mut self) {
        // D413: 需求会派生需求（`G::ctor<int>` 的体里 `: s(x)` 又要 `S::ctor<int>`），
        // 而派生出来的那一枚要**当场**物化才赶得上 `finalize_out` —— 所以这条轴跑到
        // 不动点为止：每轮取走当前清单，处理过程中新记的回填到同一份清单上。
        // 终止性由两件事共同保证：`seen_fn` 按 `fn_inst_key` 去重（同一特化只物化一次），
        // 而 `ctor_demands` 按 `(宿主类, 实参类型表)` 去重 ⇒ 清单每轮严格变短或为空。
        loop {
            // D321 的那一闸在结算构造需求时也可能落下 (见 `request_ctor_demand` 的宽度闸)。
            // 口径与上面工作表那一条完全相同：**闸落 ⇒ 一律不再展开**, 剩下的需求丢掉。
            // 继续跑就是继续申请实例、继续吃内存, 而报错也已经不可靠 (见调用点)。
            if self.resource_limit.is_some() {
                break;
            }
            let demands = std::mem::take(&mut self.ctor_demands);
            let deep = std::mem::take(&mut self.ctor_param_demands);
            if demands.is_empty() && deep.is_empty() {
                break;
            }
            for (host, arg_tys) in demands {
                self.apply_ctor_demand(host, &arg_tys, true);
            }
            // D469: 第二遍跑「往下问一层」那一问，`may_descend = false` ⇒ 这一条链到此为止。
            for (host, arg_tys) in deep {
                self.apply_ctor_demand(host, &arg_tys, false);
            }
        }
    }

    /// D204 [temp.inst]/1: 结算「限定成员模板调用走查时基类实例尚未成体」的那一格。
    ///
    /// 调用点 (`wi::int_traits<T1>::get_binary_precision (x, y)`) 上的成员模板定义在
    /// 基类实例里, 而基类实例按工作表顺序排在派生实例之后才产出 —— 走查那一刻沿
    /// 基类链问属主如实答 `None`, 调用点被放弃改写, 随后
    /// `replace_template_types_in_expr` 又把它折成 `Member(Ident(实例名), m)` 漏到
    /// sema (`identifier '…' is not a value (类别 class)`)。
    ///
    /// 与 D413/D426 同一条纪律: 全部实例产出之后再重判一次。这一遍只重跑既有的
    /// 声明走查 (改写本身幂等: 已改成 C 名的调用点不再匹配任何一支), 不新增候选
    /// 推导口径, 也不按裸名猜属主 —— 答不出的那一格仍原样交回。
    fn apply_deferred_static_member_tpl(&mut self) {
        if !self.deferred_static_member_tpl {
            return;
        }
        self.deferred_static_member_tpl = false;
        self.in_deferred_pass = true;
        // 此刻基类实例已在缓存里, 按它们的类体补齐成员模板候选 (登记自带去重)。
        self.reg.refresh_instance_member_templates();
        let saved_point = self.point.clone();
        let saved_out = self.current_out;
        let saved_is_class = self.current_is_class;
        let saved_in_body = self.in_template_body;
        self.current_out = None;
        self.current_is_class = false;
        self.in_template_body = false;
        // 结算轮的 `point` 必须逐项重置: 沿用主循环最后一项的锚点 (实例发射点,
        // top 可能很大) 会把这一遍新产出的函数实例排到所有源声明之后, 调用点先于
        // 定义 ⇒ `undeclared identifier: __dcc_tplfn_…`。源声明按自身下标落位,
        // 实例项按它自己的 `InstPoint` 落位。
        // `decl()` 需要 `&mut self`, 与对 `self.rewritten` / `self.out` 的整体可变
        // 借用冲突; 且它自己可能 `push_out` 追加新实例。逐项 clone → 走查 → 写回,
        // 既有项的下标与顺序都不动, 结算期间新产出的实例照常留在表里。
        for i in 0..self.rewritten.len() {
            self.point = InstPoint {
                top: i,
                ..InstPoint::default()
            };
            let mut d = self.rewritten[i].clone();
            self.decl(&mut d);
            self.rewritten[i] = d;
        }
        for i in 0..self.out.len() {
            let p = self.out[i].1.clone();
            self.point = p;
            // 依赖边要挂到**这一枚实例自己**头上 (`ensure_fn_instance` 只在
            // `current_out` 有值时记边), 所以这里必须逐项还原它的 out 下标;
            // 一律填 `None` 会让这一遍新产出的定义永远排不到调用者之前。
            self.current_out = Some(i);
            let mut d = self.out[i].2.clone();
            self.decl(&mut d);
            self.out[i].2 = d;
        }
        self.point = saved_point;
        self.current_out = saved_out;
        self.current_is_class = saved_is_class;
        self.in_template_body = saved_in_body;
        self.in_deferred_pass = false;
    }

    /// D426: 结算**成员函数模板调用**需求 —— 与 [`Self::apply_ctor_demands`] 同一条
    /// D426: 解析一次「成员模板调用」的候选与实参, 记进 `member_demands`。
    ///
    /// 两个请求点共用这一份判据 (不许各写一份候选表口径):
    ///   * 对象表达式 `s.f (4)` / `p->f (x)` (被调名是 `Member`/`PtrMember`);
    ///   * 成员体里的**非限定**调用 `g (x)` —— 隐式 `(*this).g (x)`, 被调名是 `Ident`
    ///     却被 D107 守卫 (成员名遮蔽) 拦在自由模板单态化之外, 没有这一跳就只剩
    ///     sema 的 `undeclared identifier` (成员模板在 sema 没有符号)。
    ///
    /// 任一环答不出 (推不出实参类型 / 候选表里没有 / 依赖实参尚未代入) 一律返 false,
    /// 调用点照原样交回既有路径 —— 这里绝不 `note_no_match`。
    fn record_member_demand(
        &mut self,
        class_name: &str,
        member: &str,
        args: &[CppExpr],
        alias_scope: &[String],
    ) -> bool {
        let Some(qname) = self.member_template_qname(class_name, member) else {
            return false;
        };
        let mut arg_tys: Vec<MangleType> = Vec::with_capacity(args.len());
        for a in args.iter() {
            match self.infer_call_arg_ty(a) {
                Some(t) => {
                    arg_tys.push(self.resolve_member_aliases(&t, alias_scope, ALIAS_RESOLVE_DEPTH))
                },
                None => {
                    if std::env::var("DCC_TPL_DEBUG").is_ok() {
                        eprintln!("[tpl] d426 arg-infer-fail qname={qname} arg={a:?}");
                    }
                    return false;
                },
            }
        }
        // D1175: 推导路只看模板候选表, 看不见宿主里同名的**非模板**重载。把一枚
        // 模板特化注入进类体后, sema 的重载决议可能改选它而非原本正确的非模板
        // (实测 `std::vector<int>::insert (end, count, value)` 被 `insert<InputIt>`
        // 抢走, `InputIt` 推成 int ⇒ 体内 `*i` 报 dereference of non-pointer type)。
        // 同名同元数的非模板成员在场时, 这一枚调用交回 sema 的普通成员决议 ——
        // 显式 template-id 走 `record_member_demand_explicit`, 不经此门, 语义不变。
        if self.nontemplate_member_arity_in_host(class_name, &qname, member, arg_tys.len()) {
            if std::env::var("DCC_TPL_DEBUG").is_ok() {
                eprintln!("[tpl] d426 non-template-arity {qname}/{member} arity={}", arg_tys.len());
            }
            return false;
        }
        let Some((idx, resolved)) = self.reg.deduce_for_member_call(&qname, &arg_tys) else {
            if std::env::var("DCC_TPL_DEBUG").is_ok() {
                eprintln!("[tpl] d426 deduce-fail qname={qname} args={arg_tys:?}");
            }
            return false;
        };
        // 依赖实参 (`s.f (x)` 里 `x : T`) 的实例化留给真正代入后的那一遍。
        if self.any_arg_dependent(&resolved, alias_scope) {
            return false;
        }
        if std::env::var("DCC_TPL_DEBUG").is_ok() {
            eprintln!(
                "[tpl] d426 member-call qname={qname} idx={idx} args={:?}",
                arg_tys
                    .iter()
                    .map(crate::cpp::template::type_key)
                    .collect::<Vec<_>>()
            );
        }
        self.push_member_demand(&qname, idx, resolved)
    }

    /// D618: **显式模板实参**那一条注册口 —— `s.f<int> (4)` / `s.template f<U> (x)`。
    ///
    /// 与 [`Self::record_member_demand`] 同一座候选表与同一条登记尾段, 区别只在
    /// 候选选择: 实参已由调用点写出, **不做推导**, 走
    /// [`TemplateRegistry::normalize_args_for_member_call`] (补默认值 + `requires`
    /// + 签名可行性 + 同指纹优先有体)。实参里还有未代入的模板形参 (`f<U>`) 时
    /// 由 `any_arg_dependent` 拦下 —— 实例体那一趟代换后才落。
    fn record_member_demand_explicit(
        &mut self,
        class_name: &str,
        member: &str,
        explicit: &[MangleType],
        call_args: &[CppExpr],
        alias_scope: &[String],
        bypass_close_door: bool,
    ) -> bool {
        let Some(qname) = self.member_template_qname(class_name, member) else {
            return false;
        };
        // D618 关门: 判据移到候选解析之后 —— D1063 要在知道注入特化的**签名**之后
        // 才问这道门 (签名与非模板同名重载不同时放行, 同签名才关门守 D622)。
        let targs: Vec<MangleType> = explicit
            .iter()
            .map(|t| self.resolve_member_aliases(t, alias_scope, ALIAS_RESOLVE_DEPTH))
            .collect();
        if std::env::var_os("DCC_FOLD_TRACE").is_some() && member == "set" {
            eprintln!("[mex] {qname} explicit={explicit:?} targs={targs:?}");
        }
        if self.any_arg_dependent(&targs, alias_scope) {
            return false;
        }
        // D279 [over.match.viable]/1: 模板实参已给定时**仍然**要用调用实参选候选 ——
        // 同名重载 `f (T)` / `f (T *)` 在模板层面都可解析 (`f<int>`), 只有形参表能分开。
        // 推不出某位实参类型时不参与否决 (与自由模板那条路同一保守口径)。
        let mut arg_tys: Vec<Option<MangleType>> = Vec::with_capacity(call_args.len());
        // D1103: 可行性用**类型**, 推导用**类型 + 值类别** —— 两问不同。
        let mut deduce_arg_tys: Vec<Option<MangleType>> = Vec::with_capacity(call_args.len());
        for a in call_args.iter() {
            arg_tys.push(self.infer_call_arg_ty(a).map(|t| {
                self.resolve_member_aliases(&t, alias_scope, ALIAS_RESOLVE_DEPTH)
            }));
            deduce_arg_tys.push(self.infer_call_arg_ty_deduce(a).map(|t| {
                self.resolve_member_aliases(&t, alias_scope, ALIAS_RESOLVE_DEPTH)
            }));
        }
        let Some((idx, resolved)) = self.reg.normalize_args_for_member_call(
            &qname,
            &targs,
            &arg_tys,
            &deduce_arg_tys,
        ) else {
            if std::env::var("DCC_TPL_DEBUG").is_ok() {
                eprintln!("[tpl] d618 explicit-fail qname={qname} args={targs:?}");
            }
            return false;
        };
        // D618 关门 (D1063 精化): 非模板同名成员在场时, 只在**注入特化与其中一枚
        // 非模板同签名**这一格才关门 (D622 那枚静默错值只在这一格发生: sema 分不清
        // 同名同签名的两个实体, 实测 `s.f<int>(4)` 挑非模板)。签名不同 (如
        // `push_back(label_text&&)` vs `push_back(unique_ptr<pp_token>)`) 时 sema
        // 靠实参自会选中特化那一支, 不该被挡成 `unsupported expression kind`。
        // D1058 的隐式 `this` 路仍整条绕门 (那一路的签名已由调用点实参锁定)。
        if !bypass_close_door
            && self.nontemplate_member_in_host(class_name, &qname, member)
            && self.member_specialization_sig_collides(&qname, idx, &resolved, member)
        {
            if std::env::var("DCC_TPL_DEBUG").is_ok() {
                eprintln!("[tpl] d618 close-door {qname} (非模板同签名成员在场, 界外 D622)");
            }
            self.d618_closed_door = true;
            return false;
        }
        if std::env::var("DCC_TPL_DEBUG").is_ok() {
            eprintln!(
                "[tpl] d618 member-call qname={qname} idx={idx} args={:?}",
                targs
                    .iter()
                    .map(crate::cpp::template::type_key)
                    .collect::<Vec<_>>()
            );
        }
        self.push_member_demand(&qname, idx, resolved)
    }

    /// [class.member.lookup]/2: 成员模板可能定义在基类里, 实体归属**定义它的那一枚
    /// 类**。`class_name::member` 直接登记为模板就用它, 否则沿非依赖基类链上溯。
    fn member_template_qname(&self, class_name: &str, member: &str) -> Option<String> {
        if let Some(part) = self.registered_class_part_of(class_name, member) {
            return Some(format!("{part}::{member}"));
        }
        self.member_template_owner_via_bases(class_name, member)
            .map(|owner| format!("{owner}::{member}"))
    }

    /// D619: 「这一格里的成员模板登记在**哪个类段**下」的唯一问答 —— 两票:
    ///   ① 书写名直接命中 (`S::f`);
    ///   ② 书写名只是末段短名时, 按**本 TU 唯一的链**还原再问一次。
    ///
    /// ② 为什么必须有: 使用点交出的类名是 parser 剥过前缀的末段 (`O::I i;` 里 `i` 记的是
    /// `Class("I")`, 基类 clauses 里 `struct J : IB` 的基名是 `IB`), 而 `collect_templates_from_decl`
    /// 的 Class 臂按 `join_prefix` 把类体内的成员模板登记成**书写链** `O::I::f` —— 问 `I::f`
    /// 永远落空 ⇒ 假拒 (`member 'f' not found` 硬错)。链不唯一 (兄弟嵌套类同名) 时**不猜**,
    /// 交回 `None` 维持原有的如实硬错。
    fn registered_class_part_of(&self, class: &str, member: &str) -> Option<String> {
        if self.reg.has_template_named(&format!("{class}::{member}")) {
            return Some(class.to_string());
        }
        self.class_written_chain(class)
            .filter(|chain| self.reg.has_template_named(&format!("{chain}::{member}")))
    }

    /// D619: 「使用点手里那枚类名」→ 登记侧的**书写链**。唯一才答, 判据只一座
    /// ( [`TemplateRegistry::unique_class_chain`]), 宿主折回短名那一问读同一座。
    fn class_written_chain(&self, short: &str) -> Option<String> {
        self.reg.unique_class_chain(short)
    }

    /// D619: 登记键里的**类那一段** → 宿主在 AST 里携带的名字。
    ///
    /// 嵌套类的 `ClassDecl.name` 是末段短名 (`O::I` 的 `I`), 而成员模板按书写链登记
    /// (`O::I::f`): 物化出来的特化要注进**那一枚类体**, 注入侧 ([`inject_member_fn_into_class`])
    /// 匹配的是 `ClassDecl.name` ⇒ 链必须折回短名, 否则注入落空、调用点照旧硬错。
    /// 只在「这条链唯一对应那个短名」时折 (同一条 `unique_class_chain` 判据挡住同名
    /// 兄弟嵌套类 —— 注进别家的类体就是静默错值)。本来就是类表键的名字一字不动:
    /// 实例类名 (`__dcc_template_…`) 与顶层类都走这一支。
    fn member_host_of(&self, owner: &str) -> String {
        if self.env.class_fields.contains_key(owner) || self.env.class_mfns.contains_key(owner) {
            return owner.to_string();
        }
        let short = owner.rsplit("::").next().unwrap_or(owner);
        match self.class_written_chain(short) {
            Some(chain) if chain == owner => short.to_string(),
            _ => owner.to_string(),
        }
    }

    /// D618 关门那一问 ([temp.arg.explicit]/3): 被调名写成 template-id 时, **非模板**
    /// 同名成员不是候选。这一位本站交不到 sema —— 物化出来的特化与那枚非模板成员在 sema
    /// 那里同名同键, 由它自己的决议挑, 实测挑的是非模板那一支 (`s.f (4) / s.f<int> (4) /
    /// s.f<short> (4)`: g++ `4 5 5` / dcc `4 4 4` ⇒ **静默错值**, 界外红线 `D622`)。
    /// 交不出就关门: 宿主 / 属主 / 规范属主三处任一在表里命中这枚成员名, 显式实参那一路
    /// **不登记、不重写**, 调用点如实落硬错 (修前那一形本来就是硬错, 关门不新增红线)。
    fn nontemplate_member_in_host(&self, class_name: &str, qname: &str, member: &str) -> bool {
        let owner_of = |q: &str| q.rsplit_once("::").map(|(o, _)| o.to_string());
        let hits = |k: &str| {
            self.env
                .class_plain_mfns
                .get(k)
                .map(|s| s.contains(member))
                .unwrap_or(false)
        };
        [
            Some(class_name.to_string()),
            owner_of(qname),
            owner_of(&self.reg.canonical_name(qname)),
        ]
        .iter()
        .flatten()
        .any(|k| hits(k))
    }

    /// D1175: 宿主里是否有同名、同元数的**非模板**成员函数。
    ///
    /// 推导路 ([`Self::record_member_demand`]) 用它避开一类假阳性: 模板候选表
    /// 里总有 `insert<InputIt>(pos, first, last)` 这类泛化重载, 而调用点其实
    /// 匹配宿主的非模板 `insert(pos, count, value)`。注入前者会让 sema 改选
    /// 错误实体 (`InputIt` 被推成 `int`, 体内 `*i` 直接硬错)。元数相等是保守
    /// 下界 —— 显式 template-id 不经本问 ([`Self::record_member_demand_explicit`])。
    fn nontemplate_member_arity_in_host(
        &self,
        class_name: &str,
        qname: &str,
        member: &str,
        arity: usize,
    ) -> bool {
        let owner_of = |q: &str| q.rsplit_once("::").map(|(o, _)| o.to_string());
        let hits = |k: &str| {
            self.env
                .class_plain_mfn_params
                .get(k)
                .and_then(|m| m.get(member))
                .is_some_and(|sigs| sigs.iter().any(|s| s.len() == arity))
        };
        [
            Some(class_name.to_string()),
            owner_of(qname),
            owner_of(&self.reg.canonical_name(qname)),
        ]
        .iter()
        .flatten()
        .any(|k| hits(k))
    }

    /// D1063: 注入的成员模板特化与宿主非模板同名成员**是否同签名**。
    ///
    /// D622 的静默错值只发生在「同名同签名」这一格 —— sema 分不清注入的特化与
    /// 宿主那枚非模板 (`s.f<int>(4)` 撞 `f(int)`, 实测挑非模板读 4 / g++ 5)。
    /// 签名不同时 sema 靠实参自会选中特化那一支, 关门只会造成假拒
    /// (`unsupported expression kind: MemberTemplate`)。本函数按候选 idx 与已解
    /// 析的实参实例化出特化, 拿出形参类型与 `class_plain_mfn_params` 逐位比。
    /// 拿不到候选 / 形状不认得时保守交 `true` (维持关门, 不放松红线)。
    fn member_specialization_sig_collides(
        &self,
        qname: &str,
        idx: usize,
        resolved: &[MangleType],
        member: &str,
    ) -> bool {
        let Some(td) = self.reg.templates.get(idx) else {
            return true;
        };
        let Some(full) = self.reg.resolve_args(td, resolved) else {
            return true;
        };
        let inst = crate::cpp::template::instantiate_decl_with_template_params(
            &td.decl,
            &td.param_names,
            &full,
            None,
            &td.template_params,
        );
        let sig: Vec<MangleType> = match &inst {
            CppDecl::MemberFn { params, .. }
            | CppDecl::FreeFn { params, .. }
            | CppDecl::Ctor { params, .. } => params.iter().map(|(_, t)| t.clone()).collect(),
            _ => return true,
        };
        let owner_of = |q: &str| q.rsplit_once("::").map(|(o, _)| o.to_string());
        [owner_of(qname), owner_of(&self.reg.canonical_name(qname))]
            .iter()
            .flatten()
            .any(|k| {
                self.env
                    .class_plain_mfn_params
                    .get(k)
                    .and_then(|m| m.get(member))
                    .is_some_and(|sigs| sigs.iter().any(|s| s == &sig))
            })
    }

    /// D426/D618: 两条注册口径 (调用实参推导 / 显式模板实参) 共用的登记尾段 ——
    /// 规范名 → 属主 → 进需求清单。需求清单只许这**一个**写入口。
    fn push_member_demand(&mut self, qname: &str, idx: usize, resolved: Vec<MangleType>) -> bool {
        let canon = self.reg.canonical_name(qname);
        let Some((owner, _)) = canon.rsplit_once("::") else {
            return false;
        };
        // D619: 链形属主 (`O::I`) 折回宿主在 AST 里的那枚短名, 判据见 [`Self::member_host_of`]。
        // D1181: 两个名字**都**留在清单里 —— 短名只用于「往哪一枚类体里插」,
        // 而 `MemberFn.class` 要写成**可解析的限定名**。只留短名时, 命名空间里的
        // 类 (`json::object`) 生成的类外定义是 `object::set`, sema 的
        // `resolve_class_path("object")` 在全局作用域找不到它, 报
        // `out-of-line member 'set': unknown class 'object'`
        // (GCC `diagnostic-format-sarif.cc` 的 `tfl_obj.set<sarif_location>` 实例)。
        let host = self.member_host_of(owner);
        self.member_demands
            .push((host, owner.to_string(), canon.clone(), idx, resolved));
        true
    }

    /// D426: 结算成员模板调用清单 —— 直到清单空 (`materialize_member_specialization`
    /// 会走进化后的体, 体内还能派生新的成员调用 / 构造调用)。
    /// 纪律 (必须晚于全部实例类产出), 同一套终止性论证: 每条需求按
    /// `fn_inst_key` 去重 (`seen_fn` 的 `member:` 命名空间), 清单每轮严格变短或为空。
    ///
    /// 与构造那条队列**互相派生**: 成员体里可以构造 (`S s (x)` 记进 `ctor_demands`),
    /// 构造体里也可以调成员模板。两条结算在调用点交替跑到都空为止。
    fn apply_member_demands(&mut self) {
        loop {
            if self.resource_limit.is_some() {
                break;
            }
            let demands = std::mem::take(&mut self.member_demands);
            if demands.is_empty() {
                break;
            }
            for (host, owner, qname, idx, args) in demands {
                self.materialize_member_specialization(&host, &owner, &qname, idx, &args);
            }
        }
    }

    /// D426 [temp.inst]/1: 把 `owner` 的一枚成员函数模板特化物化出来并**放进宿主类体**。
    ///
    /// 位置就是判据: 成员调用由 sema 的类作用域查找决议, 符号必须长在类体里且名字是
    /// `MemberFn.name` (短名) —— 不能像静态成员模板那样按 `tplfn_c_name` 发出 (那条路
    /// 没有 `this`, 见 [`rename_tpl_fn_inst`] 的 D251 注释)。
    fn materialize_member_specialization(
        &mut self,
        host: &str,
        owner: &str,
        qname: &str,
        idx: usize,
        args: &[MangleType],
    ) {
        let dbg = std::env::var("DCC_TPL_DEBUG").is_ok();
        if self.refs_body_local_type(args) {
            return;
        }
        let folded = self.reg.fold_args(args);
        let args = folded.as_slice();
        let key = format!(
            "member:{}",
            TemplateRegistry::fn_inst_key(idx, qname, args)
        );
        if !self.seen_fn.insert(key) {
            return;
        }
        let Some(inst) = self.reg.instantiate_fn_at(idx, qname, args) else {
            if dbg {
                eprintln!("[tpl] d426 instantiate-none qname={qname}");
            }
            return;
        };
        let shape_kind = decl_kind_name(&inst).0;
        let Some(mut inst) = as_member_fn_shape(inst, host) else {
            if dbg {
                eprintln!("[tpl] d426 not-member-shape qname={qname} kind={shape_kind}");
            }
            return;
        };
        // 特化的**体**也要走一遍: 体内嵌套的模板调用 (`s.g (x)` / `S s (x)`) 是下一层
        // 请求点, 不发行就是链接期的 `undefined reference` (与 `ensure_ctor_instance`
        // 里那一跳同一理由)。走它必须在落位之前 —— 重写后的那一份才是要注入的。
        self.decl(&mut inst);
        if let CppDecl::MemberFn { class, is_inline, .. } = &mut inst {
            // 实体归属**定义它的那一枚类** (基类成员模板经 `member_template_owner_via_bases`
            // 找到的宿主就是基类): 类的身份决定 `this` 的类型与链接名。
            // D1181: 这里写**限定名** (`json::object`), 不写注入用的短名 —— 这一份
            // 稍后会作为类外定义追加到声明流, sema 要靠它 `resolve_class_path`。
            *class = owner.to_string();
            *is_inline = true;
        }
        let injected = self.inject_member_fn(host, &inst);
        if !injected && dbg {
            eprintln!("[tpl] d426 inject-miss host={host} qname={qname}");
        }
        // D1174: 类内只留声明, 带体的那一份以类外定义的形式追加到最终声明流末尾。
        // 位置是判据: 所有类 (含同命名空间里后声明的类) 此时都已登记, 特化体里
        // 的跨类引用不再让 `build_class_members` 提前失败 (D1172 的原病因)。
        if injected {
            if let CppDecl::MemberFn {
                name,
                params,
                is_const,
                is_static,
                body,
                ..
            } = &inst
            {
                if !body.is_decl {
                    let sig = format!(
                        "{}::{}|{}|{}|{}",
                        owner,
                        name,
                        is_const,
                        is_static,
                        params
                            .iter()
                            .map(|(_, t)| crate::cpp::template::type_key(t))
                            .collect::<Vec<_>>()
                            .join(",")
                    );
                    if self.emitted_member_defs.insert(sig) {
                        self.rewritten.push(inst);
                    }
                }
            }
        }
    }

    /// D426: [`Self::inject_ctor_member`] 的成员函数那一半 —— 两处来源 (改写后的原生
    /// 声明 / 实例产出) 都找一遍。
    fn inject_member_fn(&mut self, class_name: &str, inst: &CppDecl) -> bool {
        let dbg = std::env::var("DCC_TPL_DEBUG").is_ok();
        for d in self.rewritten.iter_mut() {
            if inject_member_fn_into_class(d, class_name, inst) {
                if dbg {
                    eprintln!("[tpl] d426-bind host={class_name} where=rewritten");
                }
                return true;
            }
        }
        for (_, _, d) in self.out.iter_mut() {
            if inject_member_fn_into_class(d, class_name, inst) {
                if dbg {
                    eprintln!("[tpl] d426-bind host={class_name} where=out");
                }
                return true;
            }
        }
        false
    }

    /// [`Self::apply_ctor_demands`] 的一轮：宿主类有构造模板候选就物化，没有就如实跳过。
    ///
    /// `may_descend` 只由调用方那条队列决定（浅=能下问，深=不能），本函数自己不判深度。
    fn apply_ctor_demand(&mut self, host: String, arg_tys: &[MangleType], may_descend: bool) {
        // D499 站照出的**既存**回归（与下面的使用点那一问同一格）：需求是在实参还折不开的
        // 时候记下的。委托 mem-init 的 tag 写成成员别名
        // (`typename fullness<sizeof... (Cs) >= N>::type ()`) 时，登记侧那一问
        // 「callee 写的是一枚类型」要的头段实例 (`fullness<n1>`) 到**结算这一趟**才在场，
        // 于是需求表里带的是一枚未折开的 `TplMember` 链 —— `deduce_for_ctor` 按类型身份比，
        // 比不出 `full` / `hungry` ⇒ catch-all 被选中 ⇒ 委托链每轮变长（实测一枚夹具独占
        // 1802 条 `ctorapply`，最后撞在 `runaway instantiation: …::ctor` 的宽度闸上）。
        // 结算本来就排在全部实例产出之后（D413 那条纪律），到这一格链是折得开的：
        // 交回注册表那一份真源 [`TemplateRegistry::fold_args`]，不在这里自己走链。
        let folded: Vec<MangleType> = self.reg.fold_args(arg_tys);
        let arg_tys = folded.as_slice();
        let dbg = std::env::var("DCC_TPL_DEBUG").is_ok();
        // [over.match.best]/2: 宿主类体里已有精确匹配的非模板构造时, 这次构造归
        // sema 的常规重载决议, 不物化构造模板 (否则会凭空生成 GCC 不会实例化的
        // 模板体, 见 `non_template_ctor_exactly_matches` 的台账)。
        if self.reg.non_template_ctor_exactly_matches(&host, arg_tys) {
            if dbg {
                eprintln!("[tpl] ctorwhy host={host} why=non_template_exact args={arg_tys:?}");
            }
            return;
        }
        if self.reg.ctor_candidates_of(&host).is_empty() {
            if dbg {
                eprintln!(
                    "[tpl] ctorskip host={host} args={arg_tys:?} cands=0 descend={may_descend}"
                );
            }
            if may_descend {
                self.demand_ctors_of_param_classes(&host, arg_tys);
            }
            return;
        }
        if dbg {
            eprintln!(
                "[tpl] ctorapply host={host} args={arg_tys:?} cands={}",
                self.reg.ctor_candidates_of(&host).len()
            );
        }
        self.ensure_ctor_instance(&host, arg_tys);
    }

    /// D469 [dcl.init]/16 + [dcl.init.ref]/5.2.2：「用这组实参造 `host`」问不成时，
    /// 按 `host` 各枚构造的**形参类型**再问一层。
    ///
    /// 语料与减形的那一形（`gcc/wide-int.h:1139` 的
    /// `template <typename T> wide_int_ref_storage (const T &x)`；减形
    /// `/tmp/d469/q6_native_member_template_ctor.cpp` 七行，g++ 0 / dcc 从前硬拒）：
    /// 使用点交进的是 `outer<inner>` 的 `const inner &` 形参，源是一枚标量。C++ 走两步 ——
    /// 先用 `inner` 自己的构造把源转成临时量，再绑引用；修前通道只问第一步
    /// （`ctorskip host=__dcc_template_outer_inner args=[Int] cands=0`）就静默，
    /// `inner` 那枚成员模板构造因此永不被特化，sema 端那条**本来就问对了**的转换构造问句
    /// 只能读到一张空表（`conv-ctor-ask dst='inner' src='int' … table=0`）。
    ///
    /// 三条口径上的克制，各是为了不越到别人的轴上去：
    ///   * **只登记需求，不决议**：谁赢仍由 sema 的 `select_converting_ctor` 判，本函数
    ///     连「哪一枚候选最配」都不问；
    ///   * 形参类就是 `host` 自己时跳过 —— 那是拷贝/移动那一轴（`D137`/`D429`）；
    ///   * 只按**元数相同**的形参表逐位配对（[over.match.funcs]/4），不猜省略的实参。
    fn demand_ctors_of_param_classes(&mut self, host: &str, arg_tys: &[MangleType]) {
        let dbg = std::env::var("DCC_TPL_DEBUG").is_ok();
        let sigs: Vec<Vec<MangleType>> = match self.env.class_ctor_params.get(host) {
            Some(v) => v.clone(),
            None => {
                if dbg {
                    eprintln!("[tpl] ctordesc host={host} why=no_ctor_param_table");
                }
                return;
            },
        };
        for sig in &sigs {
            if sig.len() != arg_tys.len() {
                continue;
            }
            for (pty, aty) in sig.iter().zip(arg_tys) {
                let Some((pname, pargs)) = ctor_param_class_target(pty) else {
                    continue;
                };
                // 源已经点名了那一枚类 ⇒ 不需要用户定义转换, 本条不相干
                if arg_names_class(aty, &pname, &pargs) {
                    continue;
                }
                let asked = if pargs.is_empty() {
                    pname
                } else {
                    // 形参是一枚类模板特化：实例先要存在 ([class]/2)，宿主名走注册表那条桥
                    // (与 [`Self::host_class_name`] 同一份换算，不在这里拼名字)。
                    self.instantiate_class_ref(&pname, &pargs);
                    self.reg.declared_instance_name(&pname, &pargs)
                };
                if asked == host {
                    continue;
                }
                if dbg {
                    eprintln!("[tpl] ctordesc host={host} param_class={asked} arg={aty:?}");
                }
                self.push_ctor_param_demand(&asked, aty);
            }
        }
    }

    /// [`Self::demand_ctors_of_param_classes`] 那一条队列的唯一入口：折叠规范形 + 去重。
    ///
    /// 折叠口径与 [`Self::request_ctor_demand`] 相同（`D465`：需求表里只存折开别名之后的
    /// 类型），两份队列各自只有一个入口，不在别处再折。
    fn push_ctor_param_demand(&mut self, host: &str, arg: &MangleType) {
        let folded = self.fold_class_alias(arg);
        let args = vec![folded];
        if self
            .ctor_param_demands
            .iter()
            .any(|(h, a)| h == host && a == &args)
        {
            return;
        }
        self.ctor_param_demands.push((host.to_string(), args));
    }

    /// D413: 把合成出来的构造特化**放进宿主类的类体**，而不是当一枚类外定义插回声明流。
    ///
    /// 位置就是这条修法的判据：sema 按声明流顺序处理体，转换构造候选表在**使用点那一刻**
    /// 必须已经装着这枚构造；按锚点插到使用点之后（函数实例那条 `fn_inst_point` 的落位
    /// 口径）对函数成立 —— 调用只需要原型 —— 对构造不成立，实测
    /// `struct storage { template <typename T> storage (const T &x); }; storage s = 7;`
    /// 会编成「候选表里没有它」的同一条硬错。类体则是 [class.member] 的定义位置本身。
    /// 找不到宿主类（源流里类声明排在请求点之后、或实例类还没产出）时交回锚点插入那条
    /// 路，行为不优于也不劣于修前。
    fn inject_ctor_member(&mut self, class_name: &str, inst: &CppDecl) -> bool {
        for d in self.rewritten.iter_mut() {
            if inject_ctor_into_class(d, class_name, inst) {
                if std::env::var("DCC_TPL_DEBUG").is_ok() {
                    eprintln!("[tpl] ctorbind host={class_name} where=rewritten");
                }
                return true;
            }
        }
        for (_, _, d) in self.out.iter_mut() {
            if inject_ctor_into_class(d, class_name, inst) {
                if std::env::var("DCC_TPL_DEBUG").is_ok() {
                    eprintln!("[tpl] ctorbind host={class_name} where=out");
                }
                return true;
            }
        }
        if std::env::var("DCC_TPL_DEBUG").is_ok() {
            eprintln!("[tpl] ctorbind host={class_name} where=NONE");
        }
        false
    }

    /// D426: **值对象**的静态类型 → 成员模板登记的宿主类名。剥引用 / cv / 指针层
    /// (`(*p).f (x)` 折叠后对象是引用, `p->f (x)` 的对象是指针), 其余交回
    /// [`Self::host_class_name`] 那一份唯一真源 (别名折叠 + 模板特化 → 实例名的桥)。
    fn object_class_name(&self, ty: &MangleType) -> Option<String> {
        match ty {
            MangleType::Reference { to, .. }
            | MangleType::RvalueReference { to, .. }
            | MangleType::Qualified { to, .. }
            | MangleType::Pointer { to, .. } => self.object_class_name(to),
            _ => self.host_class_name(ty),
        }
    }

    /// D413: 使用点写的类名 → 宿主类的**登记名**。两步都用既有的唯一真源，不在这里
    /// 补第二份拼名规则：别名先由 [`Self::resolve_member_aliases`] 折掉
    /// （`typedef generic<storage> G;` 那一形，实测使用点只看见 `G`），模板特化名再由
    /// [`TemplateRegistry::written_spec_args`] + [`TemplateRegistry::instance_class_name`]
    /// 换成实例键（与 sema 查同名特化同一份编码，D170 那条红线）。
    fn host_class_name(&self, ty: &MangleType) -> Option<String> {
        let folded = self.resolve_member_aliases(ty, &[], 6);
        match &folded {
            MangleType::Class(n) => Some(n.clone()),
            // 别名折开之后是一枚**特化形** (`typedef generic<storage> G;` 那一形)。
            // 宿主类在声明流与注册表里的名字是 `instantiated_class_name` 那个下划线形
            // (`__dcc_template_generic_storage`)，而 `key_for` 的 `generic<storage>` 是
            // 注册键 —— 成员模板登记走的是前者 (见 `register_instance_member_templates`)。
            // 换算必须走 `declared_instance_name` 那一条桥 (规范名 + 折叠依赖常量子式)：
            // 自己拼 `instantiated_class_name` 的「书写名 + 未折叠实参」那一路时，实参是
            // `traits<T>::se` 这类常量表达式的实例会算出另一个名字 —— 实测
            // `gw<stor<traits<long>::se, traits<long>::hdp>> xi (x);` 请求端算
            // `__dcc_template_gw_t_stor_tm_traits_long_se_tm_traits_long_hdp`，
            // 而登记端落的是 `__dcc_template_gw_t_stor_n0_n0` ⇒ 候选表查空，
            // 墙停在 `conversion from 'long' to non-scalar type …` (generator 榜首 22 枚 TU)。
            MangleType::Template { name, args } => {
                Some(self.reg.declared_instance_name(name, args))
            },
            _ => None,
        }
    }

    /// D440: 一个工作表项的走查语境里**仍在作用域**的模板形参名 (依赖判定真源,
    /// 见 [`Self::ctx_dep_params`])。
    ///
    /// - 源模板项 (`in_template_body`): 该项自己的形参名 (不再用 TU 全体);
    /// - 实例类项: 生成它的模板的形参名 —— 体已代入, 这些名字只为「代入缺口」
    ///   兜底 (真残留的形参名仍判依赖);
    /// - 函数实例项: 源函数模板的形参名 (同上);
    /// - 命名空间 / extern 块 / 非模板声明: 空集 —— 其内被走查的体都是具体代码,
    ///   模板体 (`CppDecl::Template`) 没有 decl 臂, 不会在这里走查。
    fn ctx_dep_params_for(&self, decl: &CppDecl) -> HashSet<String> {
        if self.in_template_body {
            return match decl {
                CppDecl::Template { params, .. } => {
                    params.params.iter().map(|p| p.name.clone()).collect()
                },
                _ => self.dep_params.clone(),
            };
        }
        let mut out = HashSet::new();
        let mut add_class = |c: &str| {
            if let Some(p) = self.reg.instance_dep_params.get(c) {
                out.extend(p.iter().cloned());
            }
        };
        match decl {
            // D1094: 这里**没有** `CppDecl::Template` 臂, 且**不需要**。
            //
            // D1092 曾在这里补过一臂 (「模板声明自己的形参名就是这一项的依赖形参」),
            // 那个诊断是**错的**: 源模板**声明**的体根本不参与单态化 (模板声明项收集到
            // 0 条引用), 所以「走查模板声明时推出占位实例」这件事在本仓库从未发生。
            //
            // 而且那一臂**不可达**: 本函数只有一个调用点 (工作表循环里), 那里
            // `r.in_template_body` 刚被设成 `matches!(decl, CppDecl::Template { .. })`
            // —— `decl` 是 `Template` 时上面那条 `if self.in_template_body` 已经提前
            // 返回了 (那一臂给的正是「该项自己的形参名」)。真源见
            // [`Self::ctx_dep_params`]。
            CppDecl::Class(c) => add_class(&c.name),
            CppDecl::FreeFn { name, .. } | CppDecl::MemberFn { name, .. } => {
                if let Some(p) = self.fn_inst_dep.get(name) {
                    out.extend(p.iter().cloned());
                }
            },
            CppDecl::Ctor { class, .. } | CppDecl::Dtor { class, .. } => add_class(class),
            CppDecl::OperatorFn {
                class: Some(class), ..
            } => add_class(class),
            _ => {},
        }
        out
    }

    /// D440: **登记侧**的形参集 —— 「这枚类 (源模板或实例) 自己的模板形参叫什么」。
    ///
    /// 与 [`Self::ctx_dep_params_for`] 是两条正交的轴: 那条回答「此刻的走查语境里哪些名字
    /// 是形参」(非限定名查找语义, 按 AST 位置判); 这条回答「这张表里那一格的目标是不是
    /// **它自己那枚模板**未代入的形参」—— 一个关于登记时刻的事实, 与谁在什么时候问无关。
    /// 成员别名链上「跳过未代入目标」的判据必须用这一条: 用语境集会把源键 `base_d` 的
    /// `Class("D")` 读成一个具体目标, 于是它与实例键 `base_d_int` 的 `Int` 被当成跨作用域
    /// 冲突 → 置 `None` → 「继承来的成员别名」整族又被误抑 (实测
    /// `struct derived : base_d<int>` 的 `value_type` 不再折成 `int`,
    /// CodeReview M2 那一格红)。
    fn class_template_dep_params(&self, class_key: &str) -> HashSet<String> {
        if let Some(p) = self.reg.instance_dep_params.get(class_key) {
            return p.clone();
        }
        match self.reg.find(class_key) {
            Some(td) => td.param_names.iter().cloned().collect(),
            None => HashSet::new(),
        }
    }

    /// D446: 链条目 `c` 是**类模板的源体** (未实例化的那一格) 时, 目标写成「同一体内的
    /// 另一枚成员别名」的, 与目标是形参 `D` 完全同性质 —— 都要等实例化才有含义
    /// ([temp.dep.type]/9: 当前实例的成员是依赖名)。
    /// `template<typename D> struct two_hop { typedef D value_type; typedef value_type
    /// reference; };` 的 `reference` 目标就是 `Class("value_type")`: 源键给这一格、实例键
    /// 给已折到底的 `long`, 旧判据把两者当成跨作用域冲突置 `None`, 于是**两跳**继承别名
    /// 整族又被误抑 (实测夹具 `d114_inherited_member_alias_arg` 的 `reference` 那一格交棒
    /// sema, 报 `undeclared identifier: tpl_add`)。
    ///
    /// 只对**源体**生效: 普通类 (`struct plain { typedef int own_type; typedef own_type nt; }`)
    /// 里 `own_type` 是具体类型, 那一格必须照旧参与聚合; 实例格的目标在单态化时已由 D445
    /// 就地折实, 同样不跳过。
    fn alias_target_still_names_body_alias(
        &self,
        class_key: &str,
        target: &MangleType,
    ) -> bool {
        if crate::cpp::template::is_instance_class_name(class_key) {
            return false;
        }
        // 「源体」= 这个名字在注册表里就是一枚类模板 (实例键带 `__dcc_template_` 前缀,
        // 上面已排除)。
        if self.reg.find(class_key).is_none() {
            return false;
        }
        let n = match target {
            MangleType::Class(n) => {
                crate::cpp::sema::elaborated_tag_name(n).unwrap_or(n).to_string()
            },
            _ => return false,
        };
        let short = crate::cpp::template::short_name(&n).to_string();
        match self.env.class_typedefs.get(class_key) {
            Some(m) => m.contains_key(short.as_str()) || m.contains_key(n.as_str()),
            None => false,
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
    /// D1106: 「当前类 → 基类链」这一问的**唯一真源** (BFS + visited 闸)。
    ///
    /// 成员模板属主 ([`Self::member_template_owner_via_bases`])、非模板成员存在性
    /// (D1106 `note_no_match` 那一格) 走的是**同一条链** —— 两份抄本必然漂移
    /// (派生类里非限定调用 `set (...)`, 普通成员在基类, 模板在更基类)。
    fn class_and_bases(&self, class_name: &str) -> Vec<String> {
        let mut seen: HashSet<String> = HashSet::new();
        let mut out = Vec::new();
        let mut queue = std::collections::VecDeque::new();
        queue.push_back(class_name.to_string());
        while let Some(c) = queue.pop_front() {
            if !seen.insert(c.clone()) {
                continue;
            }
            out.push(c.clone());
            if let Some(bases) = self.env.class_bases.get(&c) {
                for (bname, bargs) in bases {
                    match bargs {
                        Some(args) => {
                            if let Some(inst) = self.reg.instance_class_name(bname, args) {
                                queue.push_back(inst);
                            }
                        },
                        None => queue.push_back(bname.clone()),
                    }
                }
            }
        }
        out
    }

    /// 当前类或任一基类里有没有这枚**非模板**成员函数 ([class.member.lookup])。
    /// 判定不挑一个 —— 沿链任一命中即为真 (判据是「sema 看得见候选」, 不是「选哪枚」)。
    fn plain_member_in_hierarchy(&self, class_name: &str, member: &str) -> bool {
        // `class_plain_mfns` 的键是**短类名** (D618 并集口径), 基类链里可能带命名空间
        // 前缀 (`json::object`) —— 两处必须按同一短名口径问, 不能逐字比。
        fn short(n: &str) -> &str { n.rsplit_once("::").map(|(_, s)| s).unwrap_or(n) }
        self.class_and_bases(class_name).iter().any(|c| {
            self.env
                .class_plain_mfns
                .get(short(c))
                .map(|s| s.contains(member))
                .unwrap_or(false)
        })
    }

    fn member_template_owner_via_bases(&self, class_name: &str, member: &str) -> Option<String> {
        let mut seen: HashSet<String> = HashSet::new();
        let mut queue = std::collections::VecDeque::new();
        queue.push_back(class_name.to_string());
        while let Some(c) = queue.pop_front() {
            if !seen.insert(c.clone()) {
                continue;
            }
            if c != class_name {
                // D619: 基类那一格同样问「登记在哪个类段下」—— 同一座问答, 不另开口径。
                // 嵌套基类常写成裸末段 (`struct O { struct IB {…}; struct J : IB {}; };`
                // 的基名是 `IB`), 而成员模板登记在书写链 `O::IB::g` 下。
                if let Some(part) = self.registered_class_part_of(&c, member) {
                    return Some(part);
                }
            }
            if let Some(bases) = self.env.class_bases.get(&c) {
                for (bname, bargs) in bases {
                    match bargs {
                        // 类模板基类: (基名, 实参) → 实例化键 (成员模板按实例名登记)。
                        Some(args) => {
                            if let Some(inst) = self.reg.instance_class_name(bname, args) {
                                queue.push_back(inst);
                            }
                        },
                        // D426: **普通类**基类 (`struct D : B`) 的登记键就是基名本身,
                        // 以前这里只收带实参表的基类, 于是经派生对象 `d.f (4)` 找基类
                        // 成员模板永远落空 (调用点只剩 `member 'f' not found`)。
                        None => queue.push_back(bname.clone()),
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
        let chain = self.current_class_chain();
        if chain.iter().any(|c| {
            self.env
                .class_member_names
                .get(c)
                .is_some_and(|s| s.contains(name))
        }) {
            return true;
        }
        // D1176: 继承来的成员模板不在派生类的 `class_member_names` 里。派生类
        // 构造函数里裸写 `set<json::array> (...)` 时守卫因此落空, 名字被补足成
        // `json::object::set` 后走自由模板路 —— 产出的 FreeFn 丢掉 `this`, 体内
        // 的裸 `set` 直接 `undeclared identifier`。属主上溯沿用 D426 那一条链,
        // 自由模板 (`std::forward`) 不会命中, 避免把非成员调用误当成员。
        chain
            .iter()
            .any(|c| self.member_template_owner_via_bases(c, name).is_some())
    }

    /// D114 (CodeReview M3 防御护栏): 一个类型里是否**结构地**出现本 TU 某个模板形参名
    /// (整名命中或限定名**首段**命中)。与 [`Self::type_is_dependent`] 的形参那一条同源,
    /// 但**不查别名表** (否则会递归回 `member_alias_status`)。细则见 [`mentions_dep_param`]。
    #[inline]
    fn mentions_dep_param(&self, t: &MangleType) -> bool {
        mentions_dep_param(&self.ctx_dep_params, t)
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
    /// D374: 调用实参类型 —— 在 [`infer_expr_ty`] 之上补一条「普通函数的返回类型」。
    ///
    /// `infer_expr_ty` 的 `Call` 臂只认模板实例的返回类型 (`env.fn_ret`); 普通函数
    /// (以及此前已实例化的模板) 的返回类型写在声明上, 它不查。于是
    /// `dyn_cast <scalar_int_mode> (mode_for_size (…))` 这类实参推不出类型,
    /// [temp.deduct] 的形参可行性筛只能整条放行 —— 同名重载里先登记的那枚
    /// `dyn_cast (machine_mode)` 被选中, 后续把 `opt_mode<machine_mode>` 往
    /// `machine_mode` (int) 转, 报 `cannot convert … in call argument`。
    /// 返回类型表用 D360 的 `fn_rets`; 与 `RefSink::lookup_fn_ret` 同一口径:
    /// **同名多枚返回类型不猜** (猜错就是过度实例化/静默错类型)。
    /// D1106 [expr.type.conv]/2: `T<Args>(...)` 当 `T` 是**类模板**时, 这不是函数调用
    /// 而是**临时量构造**。sema 的 `Call` 臂已有唯一真源
    /// (`template_instance_class_symbols` → `build_class_temporary`), native 的
    /// `fn_call_site` 只接**函数模板** —— 这一格必须交棒, 不许抢成「带显式模板实参的
    /// 函数调用」(那会报 `显式实参表无候选`, 而实例类根本没出生)。
    fn name_is_class_template(&self, name: &str) -> bool {
        let canon = self.reg.canonical_name(name);
        self.reg.templates.iter().any(|t| {
            t.name == canon
                && matches!(t.decl, crate::cpp::parser::CppDecl::Class(_))
        })
    }

    /// D1105 [basic.lookup.qual]/1: **命名空间作用域内写的相对限定名**必须先在包围
    /// 命名空间链上由内向外解析成绝对链 —— 查不到就原样保留 (不改写成不存在的名字)。
    ///
    /// D374 的那一座 (`fn_lookup_ns` 逐级外扩) 只覆盖**裸名** `foo` 与
    /// `CppExpr::Ident`; 限定名 `A::B` / 模板-id `A::B<...>` 写在同一处时漏掉 ⇒
    /// 同一条相对写法在「普通名」与「模板-id」两处解析出**两个身份**
    /// (实测 GCC `gcc/text-art/ruler.cc`: `insertion_sort` 拿到 `std::` 前缀,
    /// `__dcc_algo_detail::less_op` 没拿到, 后者根本不出生 ⇒
    /// `unknown class type: __dcc_template___dcc_algo_detail_less_op_...`)。
    ///
    /// 判据必须是「注册表里**确实存在**这条声明」(D615 反面: 不许编出不存在的绝对名)。
    fn qualify_relative_template_name(&self, name: &str) -> Option<String> {
        self.reg
            .qualify_relative_name(name, self.fn_lookup_ns.as_deref())
    }

    /// D1103: 实参的**值类别** ([expr.category]) 是 [temp.deduct.call]/3 推导的一部分。
    ///
    /// 转发引用 `T&&` (T 是本函数模板形参) 遇**左值**实参须推成 `U&`、遇右值须推成
    /// `U`。而值类别**不是类型的属性** —— 一枚 `unsigned char` 形参作为实参时, 它的类型
    /// 是 `unsigned char` (值), 但它**是左值**。少了这一位, 转发引用就把左值当右值收
    /// (`cannot bind rvalue reference of type 'unsigned char &&' to lvalue of type
    /// 'unsigned char'`), 把抽象类按值复制 (`cannot declare parameter 'a_1' to be of
    /// abstract type 'theme'` — GCC `gcc/text-art/tree-widget.cc` /
    /// `gcc/diagnostic-format-json.cc` 的首错)。
    ///
    /// 判据用**同一座**左值真源 [`Sema::cpp_expr_is_glvalue`] (D170: 一份真源);
    /// 枚举量另算 —— 枚举量是 prvalue ([expr.primary]/3)。
    fn cpp_arg_is_glvalue(&self, e: &CppExpr) -> bool {
        match e {
            CppExpr::Ident(n) => !self.env.enum_consts.contains_key(n.as_str()),
            CppExpr::QualifiedAccess(path, n) => {
                let q = format!("{}::{}", path.join("::"), n);
                !self.env.enum_consts.contains_key(&q)
            }
            _ => crate::cpp::sema::Sema::cpp_expr_is_glvalue(e),
        }
    }

    fn infer_call_arg_ty(&self, e: &CppExpr) -> Option<MangleType> {
        if let Some(t) = infer_expr_ty(e, &self.env) {
            // D1064: `*p` 是左值, 而 `infer_expr_ty` 只交出所指对象的裸类型。模板实参
            // 推导要靠引用层区分左值/右值(转发引用 `Args&&` 遇左值须推成 `U&`), 否则
            // `push_back<pp_token_event_id>(*event_id)` 推出空包、注入 `push_back()`,
            // sema 只能误绑非模板 `push_back(unique_ptr<pp_token>)`。只在这一处 (调用
            // 实参类型推导) 补引用层, `infer_expr_ty` 的其它消费者逐字不变。
            if matches!(e, CppExpr::UnaryOp(crate::cpp::parser::UnaryOpKind::Deref, _)) {
                return Some(MangleType::lref(Box::new(t)));
            }
            return Some(t);
        }
        let callee = match e {
            CppExpr::Call(f, _) => &**f,
            _ => return None,
        };
        let name = match callee {
            CppExpr::Ident(n) | CppExpr::QualifiedAccess(_, n) => n.as_str(),
            _ => return self.callee_written_type(callee),
        };
        let from_fn_table = {
            let table = self.fn_rets.borrow();
            match table.get(name) {
                // 同名多枚不猜 (既有口径)。
                Some(v) if v.len() == 1 => Some(v[0].clone()),
                Some(_) => None,
                None => self.callee_written_type(callee),
            }
        };
        from_fn_table
    }

    /// D1103: 实参的**类型 + 值类别** —— 供**模板实参推导**那一圈用。
    ///
    /// [temp.deduct.call]/3: 转发引用 `T&&` (T 是本函数模板形参) 遇**左值**实参须推成
    /// `U&`、遇右值须推成 `U`。而值类别**不是类型的属性** —— 一枚 `unsigned char` 形参
    /// 作为实参时, 它的类型是 `unsigned char` (值), 但它**是左值**。少了这一位,
    /// 转发引用就把左值当右值收 (`cannot bind rvalue reference of type 'unsigned char &&'
    /// to lvalue of type 'unsigned char'`), 把抽象类按值复制 (`cannot declare parameter
    /// 'a_1' to be of abstract type 'theme'` — GCC `gcc/text-art/tree-widget.cc` /
    /// `gcc/diagnostic-format-json.cc` 的首错)。
    ///
    /// 与 [`Self::infer_call_arg_ty`] 的差别**只在值类别这一位**: 「形参可行性」那一圈
    /// ([over.match.viable]) 比的是**类型**, 值类别不参与 ⇒ 那一圈仍用旧口径逐字不变。
    ///
    /// 编码沿用既有约定: `MangleType::Reference` 在推导这一圈就是「左值」的意思 (见
    /// [`crate::cpp::template::collect_bindings`] 的 D1064 那一支)。**已经带着引用层的
    /// 类型原样保留** —— 那一层的 `to_cv` 是**所指对象的 cv** (`const theme&` ⇒ 所指是
    /// const), 剥掉它就把 const 弄丢了 (实测 `binding reference of type 'theme &' to
    /// 'const theme' discards qualifiers`)。
    fn infer_call_arg_ty_deduce(&self, e: &CppExpr) -> Option<MangleType> {
        let t = self.infer_call_arg_ty(e)?;
        Some(match &t {
            // 已经带着引用层的类型原样保留 —— 那一层的 `to_cv` 是**所指对象的 cv**。
            // 唯一例外: `infer_call_arg_ty` 只按 AST 形状补了引用层 (`*p`), 没补
            // 所指对象的 cv; 推导端**知道**对象是不是 const (D1077 的 `*this`) ⇒ 补上。
            MangleType::Reference { to_cv, to }
                if !to_cv.is_const && self.expr_object_const(e) == Some(true) =>
            {
                MangleType::Reference {
                    to_cv: crate::cpp::mangle::CvBits::CONST,
                    to: to.clone(),
                }
            }
            MangleType::Reference { .. } | MangleType::RvalueReference { .. } => t,
            other => {
                if self.cpp_arg_is_glvalue(e) {
                    // D1103: 所指对象的 cv 也要带上 ([expr.ref]/1 + [class.this]/2) ——
                    // `*this` 在 const 成员函数里是 `const X` 左值。少了它, 转发引用把
                    // const 弄丢、推成 `X&`, 于是 const 实参绑不上 (实测
                    // `binding reference of type 'pretty_printer &' to 'const
                    // pretty_printer' discards qualifiers` — GCC `gcc/pretty-print.cc`
                    // 的 `::make_unique<pretty_printer> (*this)`)。
                    match self.expr_object_const(e) {
                        Some(true) if !Self::mangle_top_is_const(other) => {
                            MangleType::lref_cv(
                                crate::cpp::mangle::CvBits::CONST,
                                Box::new(other.clone()),
                            )
                        }
                        _ => MangleType::lref(Box::new(other.clone())),
                    }
                } else {
                    other.clone()
                }
            }
        })
    }

    /// D1103: 这枚类型的**顶层 const** 在不在 ([dcl.type.cv])。
    fn mangle_top_is_const(ty: &MangleType) -> bool {
        matches!(ty, MangleType::Qualified { cv, .. } if cv.is_const)
    }

    /// D1103: 这枚表达式**指着的对象**是不是 `const` ([expr.ref]/1 + [class.this]/2)。
    ///
    /// 三条来源, 都问不到就 `None` (判不出 ⇒ 不加 const):
    /// * 具名对象 (局部 / 形参 / 数据成员) ⇒ [`TplEnv::object_const`] (D1077 那一座:
    ///   数据成员的 cv = 成员自己的 cv ∪ `*this` 的 cv)。
    /// * `this` / `*this` ⇒ 当前成员函数是不是 const 成员函数 (D1077 同一来源)。
    /// * 成员链 / 下标 / 解引用 ⇒ 与成员运算符选路共用 [`object_is_const`]; 它是
    ///   唯一会沿 `p->m.n` 一路上溯到「所指对象 cv」的那一座。此前这里只认裸
    ///   `Ident` / `This`, 于是 `make_unique<string>(tok->u.string)` (`tok` 是
    ///   `const token *`) 被推成 `char *&` —— sema 看到的是 `char * const` 左值,
    ///   绑不上非 const 引用, 报 `binding reference ... discards qualifiers`。
    /// * 别的表达式 (函数调用结果 / 算术结果 …) ⇒ 判不出。
    fn expr_object_const(&self, e: &CppExpr) -> Option<bool> {
        match e {
            CppExpr::Ident(n) => self.env.object_const(n),
            CppExpr::This => Some(self.env.cur_fn_is_const),
            CppExpr::UnaryOp(crate::cpp::parser::UnaryOpKind::Deref, inner) => match &**inner {
                CppExpr::This => Some(self.env.cur_fn_is_const),
                _ => object_is_const(&self.env, e),
            },
            other => object_is_const(&self.env, other),
        }
    }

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
                    AliasStatus::NotAnAlias | AliasStatus::Unresolvable => {
                        // D444 [basic.lookup.qual]/1 + [dcl.typedef]/1: 限定符**自己**
                        // 可能是当前类作用域里的一枚成员别名 —— `typedef hash_table<T>
                        // map_t;` 之后的 `map_t::iterator` 问的是 `hash_table<T>` 那个类
                        // (GCC `gcc/mem-stats.h` 的 `mem_map_t::iterator` 正是这一形)。
                        // `class_typedefs` 按 (类名, 成员) 建键, 头段是别名时必然落空,
                        // 于是整条链被当成「不是别名」原样交给 sema, 报
                        // `unknown class type: map_t::iterator`。
                        // 头段的解释复用**裸名那同一条**规则 (`member_alias_status` 沿
                        // 类作用域链上溯), 折出的限定名一律进规范形态 `TplMember`, 由
                        // 链解析的唯一真源 [`TemplateRegistry::resolve_type_chain`] 下钻
                        // —— 不在这里拼类名文本, 否则实例嵌套类的改名 (D301) 与基类链
                        // (D442) 两条规则就多了第二份实现, 必然漂移。
                        // 只有**确实折得动**才改写: 折不动原样落回下面的既有路径,
                        // 诊断与今天逐字一致 (绝不静默换一种错法)。
                        if let Some(t) =
                            self.qualified_through_alias_head(bare, alias_scope, next)
                        {
                            return t;
                        }
                        match self.aliases.get(n.as_str()).or_else(|| self.aliases.get(bare)) {
                            Some(target) => {
                                self.resolve_member_aliases(&target.clone(), alias_scope, next)
                            },
                            None => t.clone(),
                        }
                    },
                }
            },
            MangleType::Pointer { to_cv, to } => MangleType::ptr_cv(*to_cv, Box::new(sub(to))),
            MangleType::Reference { to_cv, to } => MangleType::lref_cv(*to_cv, Box::new(sub(to))),
            // D311: 代入后若实参本身是引用 (`A<int&>` 的 `T&&`), 构造入口按
            // [dcl.ref]/9 当场坍缩 —— `T&& &&` 才留右值, 其余一律回到 `T&`。
            MangleType::RvalueReference { to_cv, to } => {
                MangleType::rref_cv(*to_cv, Box::new(sub(to)))
            },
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
            // D317: 成员别名展开保持顶层 cv。
            MangleType::Qualified { cv, to } => MangleType::qualified(*cv, Box::new(sub(to))),
            other => other.clone(),
        }
    }

    /// D444: `H::m` 的头段 `H` 若是**当前作用域里的一枚别名** (成员 typedef, 退一步
    /// TU 级 typedef), 把这条限定名换成「别名目标 :: m」的规范链, 交给链解析的唯一真源
    /// [`TemplateRegistry::resolve_type_chain`]。
    ///
    /// 头段的解释复用**裸名的同一条**规则 ([`Self::member_alias_status`] 沿类作用域链
    /// 上溯), 不另建第二张表; 结果一律进 `TplMember` 规范形态, 因为实例嵌套类的改名
    /// (D301) 与基类链 (D442) 两条规则只活在注册表那一侧 —— 在这里拼类名文本就等于
    /// 把它们复制一份, 必然漂移。
    ///
    /// 只有**折得动**才返回 `Some`: 链在注册表里解释不出来就返回 `None`, 调用点原样
    /// 保留这条名字, 诊断与改写之前逐字一致 (绝不猜类型, 也绝不用新错法换旧错法)。
    fn qualified_through_alias_head(
        &self,
        bare: &str,
        alias_scope: &[String],
        budget: u8,
    ) -> Option<MangleType> {
        let (head, rest) = bare.split_once("::")?;
        // 头段为空 (`::x`) 或末段还是限定名 (`A::b::c` 的 `b::c`) 都不在这里处理:
        // 前一种是全局标记, 后一种交回既有的逐段路径, 不在这里另起一套走法。
        if head.is_empty() || rest.is_empty() || rest.contains("::") {
            return None;
        }
        // 依赖名不许进折叠 ([temp.dep.type]): 头段是形参时它根本还不是别名。
        if self.mentions_dep_param(&MangleType::Class(head.to_string())) {
            return None;
        }
        let target = match self.member_alias_status(head, alias_scope) {
            AliasStatus::Resolved(t) => t,
            _ => self.aliases.get(head).cloned()?,
        };
        let (name, args, tail) = match &target {
            MangleType::Class(n) => (
                n.clone(),
                Vec::new(),
                vec![TplSegment::new(rest)],
            ),
            MangleType::Template { name, args } => {
                (name.clone(), args.clone(), vec![TplSegment::new(rest)])
            },
            // 别名目标自己是一条链 (`typedef Outer<T>::inner alias;`): 把 `m` 接到链尾。
            MangleType::TplMember { name, args, tail } => {
                let mut t = tail.clone();
                t.push(TplSegment::new(rest));
                (name.clone(), args.clone(), t)
            },
            _ => return None,
        };
        let norm = self.reg.normalize_template_id(&name, &args);
        let solved = self.reg.resolve_type_chain(&name, &norm, &tail)?;
        Some(self.resolve_member_aliases(&solved, alias_scope, budget))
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
                    //
                    // D440: 「未代入」的判据是**声明链条目 `c` 的那个模板**的形参表, 不是
                    // 当前走查语境的形参集 (`ctx_dep_params`)。这里问的是「这张表里那一格
                    // 的目标是不是它自己模板的形参」—— 一个关于**登记时**的事实, 与谁在
                    // 什么时候问无关。用语境集会把它读成「当前类链里没有 D 这个形参」⇒
                    // 未代入目标当成另一个目标 → 冲突置 None → 整族又被误抑 (实测
                    // `struct derived : base_d<int>` 的 `value_type` 不再折成 `int`)。
                    if mentions_dep_param(&self.class_template_dep_params(c), t)
                        || self.alias_target_still_names_body_alias(c, t)
                    {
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
                if self.ctx_dep_params.iter().any(|p| p == bare) {
                    return true;
                }
                // D114: 限定名的**首段**是模板形参 (`Descriptor::value_type`) 同样是依赖名。
                if let Some(pos) = bare.find("::") {
                    let head = &bare[..pos];
                    if self.ctx_dep_params.iter().any(|p| p == head) {
                        return true;
                    }
                }
                // 与 [`Self::resolve_member_aliases`] 共用同一个三态谓词: 只要该名**确实是**
                // 成员别名 (无论是 Unresolvable 冲突, 还是 Resolved 但解析预算耗尽后原名
                // 残留), 都判依赖 —— 两边口径不一致就会漏出签名含裸别名名的伪实体。
                !matches!(self.member_alias_status(bare, alias_scope), AliasStatus::NotAnAlias)
            },
            MangleType::Pointer { to, .. }
            | MangleType::Reference { to, .. }
            // D311: 与左值引用同口径 —— 依赖性只看所指。
            | MangleType::RvalueReference { to, .. } => {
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
            // D317: 顶层 cv 不改变依赖性。
            MangleType::Qualified { to, .. } => self.type_is_dependent(to, alias_scope),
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

    /// D374 [over.match.best]/2: 同名普通函数是否**不劣于**已推导成功的模板候选。
    ///
    /// 模板推导成功 = 形参与实参按恒等绑定 ([temp.deduct.call]); 普通重载要胜出,
    /// 必须存在一枚同元数重载在**每个**实参位都不需要更差的转换。这里只否决明确
    /// 更差的形状 (类与另一个类、类与非类之间的用户定义/跨类转换), 其余判不出的
    /// 一律答 true (交回 sema, 保持旧行为)。
    fn plain_overload_not_worse(
        &self,
        name: &str,
        tys: &[MangleType],
        alias_scope: &[String],
    ) -> bool {
        // 没有形参表 (运算符等) -> 判不出, 交回 sema。
        let Some(sigs) = self.env.fn_params.get(name) else {
            return true;
        };
        let mut same_arity = 0usize;
        for sig in sigs {
            if sig.len() != tys.len() {
                continue;
            }
            same_arity += 1;
            if tys
                .iter()
                .zip(sig.iter())
                .all(|(a, p)| self.arg_binds_directly(a, p, alias_scope))
            {
                return true;
            }
        }
        // 没有同元数普通重载: 默认参/可变参可能仍让它可行, 判不出 -> 交回。
        same_arity == 0
    }

    /// 实参类型 `a` 绑定到普通函数形参 `p` 是否**不劣于**模板的恒等绑定。
    /// 只有能证明「必须经用户定义/跨类转换」时答 false。
    fn arg_binds_directly(&self, a: &MangleType, p: &MangleType, alias_scope: &[String]) -> bool {
        let a =
            self.resolve_member_aliases(&peel_refs(a.clone()), alias_scope, ALIAS_RESOLVE_DEPTH);
        let p =
            self.resolve_member_aliases(&peel_refs(p.clone()), alias_scope, ALIAS_RESOLVE_DEPTH);
        let p = self.reg.fold_args(std::slice::from_ref(&p))[0].clone();
        if self.any_arg_dependent(std::slice::from_ref(&a), alias_scope)
            || self.any_arg_dependent(std::slice::from_ref(&p), alias_scope)
        {
            return true;
        }
        if crate::cpp::template::type_key(&a) == crate::cpp::template::type_key(&p) {
            return true;
        }
        let class_like = |t: &MangleType| {
            matches!(t, MangleType::Class(_) | MangleType::Template { .. })
        };
        !(class_like(&a) || class_like(&p))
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
            // D1057: 走查中成员模板调用名可能已被限定成 `C::m` (C 是当前类链上的
            // 类), 而守卫真源 `class_member_names` 以**短名**建键 —— 用全名查必然
            // miss, 调用落到下面的自由模板路径, 产出的 FreeFn 实例体里裸成员名
            // (`m_obstack`) 无 current_class 可解析 → `undeclared identifier`
            // (GCC `pp_token_list::push_back` 里的 `make_token<Subclass>(...)` 正是
            // 这条)。仅当限定前缀就在当前类链上时剥成短名 (命名空间前缀 `ns::f()`
            // 不碰, 避免把显式限定的自由函数误当成员); 名字仍原样留给 sema 决议。
            let chain = self.current_class_chain();
            let stripped = called
                .rsplit_once("::")
                .filter(|(prefix, _)| chain.iter().any(|c| c == prefix))
                .map(|(_, m)| m.to_string());
            let was_qualified = stripped.is_some();
            let guard_name = stripped.clone().unwrap_or_else(|| called.clone());
            if self.name_hidden_by_current_class(&guard_name) {
                // D426: 成员体里的**非限定**成员模板调用 `g (x)` 就是 `(*this).g (x)`。
                // 名字被当前类遮蔽 (守卫在此交棒 sema), 但 sema 的类作用域查找只认
                // 成员**符号**, 而成员模板没有符号 —— 直接交棒只剩 `undeclared
                // identifier`。先把这一枚调用记成成员需求 (实体按 `(*this)` 的静态类型
                // 的类作用域链找, 基类成员模板同一次 `record_member_demand` 内的
                // [class.member.lookup]/2 上溯), 特化物化进类体后 sema 照常决议。
                let mut handled = false;
                if is_call {
                    if let Some(cur) = self.env.class.clone() {
                        let scope = self.current_class_chain();
                        // D1057: 带显式模板实参 `m<Subclass>(...)` 的调用必须走
                        // 显式那条登记口 —— `record_member_demand` 只从调用实参
                        // 推导, 忽略 `<Subclass>`, 空包时推不出形参 (静默漏物化)。
                        let recorded = match &*f {
                            CppExpr::TemplateIdent { args: targs, .. } => {
                                self.record_member_demand_explicit(
                                    &cur, &guard_name, targs, args, &scope, true,
                                )
                            },
                            _ => self.record_member_demand(&cur, &guard_name, args, &scope),
                        };
                        if recorded {
                            // D1057: 注入类体的特化用短名, 调用名若还带着 `C::` 限定,
                            // sema 按 `C::m` 查不到那枚短名实体 (undeclared template
                            // identifier)。剥前缀后落回非限定形态, 让 sema 在当前类
                            // 作用域里命中注入的特化。
                            if let Some(short) = stripped {
                                // 与 arm (d) 的 `MemberTemplate → Member` 同一口径:
                                // 注入类体的是**单态**特化 (已是普通成员函数), 调用点
                                // 的 `<显式实参>` 必须一起去掉, 否则 sema 拿 template-id
                                // 找函数模板找不到, 退回去按名字决议时挑中同名非模板
                                // 重载 (`push_back<pp_token_text>` 误绑
                                // `push_back(unique_ptr<pp_token>)`)。
                                *f = CppExpr::Ident(short);
                            }
                            handled = true;
                        }
                    }
                }
                if handled {
                    return;
                }
                // D1058: 限定成员名的显式实参调用可能撞 D618 关门 (同名非模板成员
                // 在场, 界外 D622), 需求登记失败。此时回退到下方自由模板路径 ——
                // 与调用点原本的限定 template-id 拼写一致, 产出的 FreeFn 实例体内
                // 的成员模板调用仍由本守卫逐层接住。非限定名按 D107 绝不交棒。
                if !was_qualified {
                    if std::env::var("DCC_TPL_DEBUG").is_ok() {
                        eprintln!(
                            "[tpl] d107-guard name={} class={:?}",
                            guard_name, self.env.class
                        );
                    }
                    return;
                }
            }
        }
        // D114: 当前类作用域链 (成员别名依赖判定的真源作用域), 本调用点只算一次、
        // 随参数递归透传。全局上下文 (非成员函数体) 为空 不打开第二条依赖源。
        let alias_scope = self.current_class_chain();
        // (a) 显式模板实参 `foo<int>(x)`
        if let CppExpr::TemplateIdent { name, args: targs } = &*f {
            let (mut name, targs) = (name.clone(), targs.clone());
            // D1105: 相对限定 template-id 先按包围命名空间链解析成绝对链。
            if self.reg.call_candidates_named(&name).is_empty() {
                if let Some(q) = self.qualify_relative_template_name(&name) {
                    name = q;
                }
            }
            // D1106: 类模板 + `()` = 临时量构造, 交棒 sema 的唯一真源。
            // D1105/D613: 命名空间补全后的名字要**写回节点** —— 收集器/折叠/sema
            // 三侧必须读到同一份文本, 否则又分成「相对名一枚、绝对名一枚」。
            if self.name_is_class_template(&name) {
                // D1106: 表达式位置的**函数式临时量构造** `T<Args>(a…)` 也是一次构造
                // 使用点 —— 它要触发与声明初始化同一座构造需求登记, 否则那枚
                // `vector(InputIt,InputIt)` 构造模板永远不物化, sema 只剩计数构造
                // `vector(size_type, const T&)` ⇒ `cannot convert 'unsigned int*' to
                // 'unsigned long'` (实测 GCC text-art/styled-string.cc 的
                // `m_url = std::vector<cppchar_t>(begin, end)`)。
                // 与 `ctor_request_of` 的 `Call` 支问的是同一句 (`callee_written_type`)。
                let target = MangleType::Template {
                    name: name.clone(),
                    args: targs.clone(),
                };
                // 写回补全后的名字 (D613 三侧同文本), 再登记需求。
                if let CppExpr::TemplateIdent { name: n, .. } = &mut *f {
                    *n = name.clone();
                }
                // 零实参的 `T<A…>()` 是**默认构造**: `ctor_request_of` 对空实参表
                // 返回空 (那是「声明无初始化式」的口径), `register_ctor_request`
                // 那条 `instantiate_class_ref` 便永远走不到 —— 实例类不出生, sema
                // 只剩一条裸的 `Class("ns::T")`, 报 `unknown class type: ns::T`
                // (实测 GCC `std::sort(first,last)` 里的
                // `__dcc_algo_detail::less_op<It>()` -> ruler.cc 首错)。
                // 构造需求仍交给下面那一圈登记 (拷贝轴等由它统一判), 这一句只补
                // 「这枚类模板特化在本 TU 被用到了」这一件事实。
                if args.is_empty() {
                    self.instantiate_class_ref(&name, &targs);
                }
                self.ensure_ctor_for_init(&target, args);
                return;
            }
            // G(opts-diagnostic): 继承来的**成员模板**调用。调用点写的是派生类短名前缀
            // (`sarif_scheme_handler::parse_enum_value` —— 成员体内非限定调用经类作用域
            // 解析后的形态), 而模板登记在**基类**的全限定名下
            // (`gcc::diagnostics_output_spec::output_factory::scheme_handler::parse_enum_value`)。
            // `candidates_named` 是精确名字匹配, 于是 `cands=0`、整条调用不被单态化,
            // `TemplateIdent` 原样留给 sema 报 `undeclared template identifier`。
            // 仅在「精确候选为空 + 名字形如 `C::f`」这一窄条件下, 复用既有的
            // `member_template_qname` (D282 沿非依赖基类链上溯 + D619 书写链还原) 补全成
            // 注册表键; 补全后仍无候选就保持原名, 与改前行为逐字一致。
            if self.reg.call_candidates_named(&name).is_empty() {
                if let Some((cls, mem)) = name
                    .rsplit_once("::")
                    .map(|(c, m)| (c.to_string(), m.to_string()))
                {
                    let q = self.member_template_qname(&cls, &mem);
                    let q_ok = q
                        .as_ref()
                        .is_some_and(|q| !self.reg.call_candidates_named(q).is_empty());
                    if std::env::var("DCC_TPL_DEBUG").is_ok() && mem.contains("parse_enum") {
                        let suffix = format!("::{mem}");
                        let keys: Vec<&str> = self
                            .reg
                            .templates
                            .iter()
                            .map(|t| t.name.as_str())
                            .filter(|n| n.ends_with(&suffix))
                            .collect();
                        eprintln!(
                            "[qname] cls={} mem={} q={:?} q_ok={} suffix_keys={:?}",
                            cls, mem, q, q_ok, keys
                        );
                    }
                    if q_ok {
                        name = q.unwrap();
                    } else {
                        // 基类链没登记 (嵌套类 / 书写链还原不到) 时的唯一后缀回退:
                        // 全表恰好一枚**函数模板**以 `::f` 结尾才认, 多枚不猜 (D619 口径)。
                        let suffix = format!("::{mem}");
                        let mut hits = self.reg.templates.iter().map(|t| t.name.clone()).filter(|n| {
                            n.ends_with(&suffix) && !self.reg.call_candidates_named(n).is_empty()
                        });
                        if let Some(first) = hits.next() {
                            if hits.next().is_none() {
                                name = first;
                            }
                        }
                    }
                }
            }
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
            // D1103: 推导那一圈要**值类别** ([temp.deduct.call]/3), 可行性那一圈
            // ([over.match.viable]) 只比**类型** —— 两问不同, 各拿各的那一份。
            let mut deduce_arg_tys: Vec<Option<MangleType>> = Vec::with_capacity(args.len());
            if is_call {
                for a in args.iter() {
                    known_arg_tys.push(match self.infer_call_arg_ty(a) {
                        Some(t) => Some(self.resolve_member_aliases(
                            &t,
                            &alias_scope,
                            ALIAS_RESOLVE_DEPTH,
                        )),
                        None => None,
                    });
                    deduce_arg_tys.push(match self.infer_call_arg_ty_deduce(a) {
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
                self.reg.normalize_args_for_call(
                    &name,
                    &targs,
                    &known_arg_tys,
                    &deduce_arg_tys,
                )
            } else {
                self.reg.normalize_args(&name, &targs)
            };
            if std::env::var("DCC_TPL_DEBUG").is_ok() && name.contains("parse_enum") {
                eprintln!(
                    "[fcs2] resolved name={} cands={} resolved={:?}",
                    name,
                    self.reg.call_candidates_named(&name).len(),
                    resolved
                );
            }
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
                    match self.infer_call_arg_ty(a) {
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
                    if d.len() != nparams || d[args.len()..].iter().any(|x| !x.has_leaf()) {
                        self.note_no_match(&name, &targs);
                        return;
                    }
                    // 上方守卫已确证该段全带叶子, 直取 (语义不变)。
                    for e in d[args.len()..].iter().filter_map(|x| x.leaf.as_ref()) {
                        args.push(e.clone());
                    }
                }
            }
            // 实例名与候选下标都由**规范名**得出: 调用点重写出的 C 链接名必须与
            // `ensure_fn_instance` 产出的定义名一字不差。
            let canon = self.reg.canonical_name(&name);
            let name = canon.as_str();
            self.ensure_fn_instance(name, idx, &resolved);
            *f = CppExpr::Ident(folded_fn_inst_c_name(&self.reg, name, idx, &resolved));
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
        // D376: 上面那条 `TplStaticAccess` 经 `replace_template_types_in_expr` 折成
        // `Member(Ident(实例类名), 成员)` 之后, 调用点在语义层只剩「类名不是值」一条
        // 死路 —— 成员模板在 sema 没有符号 (`CppDecl::Template` 不建符号, 台账 #44)。
        // 两形在这里**同一个出口**解析: 实例类名 + 成员名, 候选表按类内成员模板
        // 同一口径登记 (`member_owner_instance_key`)。对象是变量/字段的普通成员调用
        // 不在此列 (那条归 sema); 只有折叠产物里的实例类名 (`__dcc_template_…`) 才认。
        let member_tpl_owner = match &*f {
            CppExpr::TplStaticAccess {
                name: tname,
                args: targs,
                tail,
                member,
            } => {
                if !is_call {
                    return;
                }
                // D203: 实参表先归一, 得到的 key 才与实例化时登记的那个类一致。
                let folded = self.reg.normalize_template_id(tname, targs);
                // D616: 链式形的成员模板属主是**链尾类** —— 与 `replace_template_types_in_expr`
                // 改写出的 `Member(Ident(链尾类), 成员)` 同一属主, 两形在此汇合。
                let class_name = if tail.is_empty() {
                    self.reg.instance_class_name(tname, &folded)
                } else {
                    match self.reg.resolve_type_chain(tname, &folded, tail) {
                        Some(MangleType::Class(cn)) => Some(cn),
                        _ => None,
                    }
                };
                match class_name {
                    Some(class_name) => Some((class_name, member.clone())),
                    None => return,
                }
            },
            CppExpr::Member(obj, member) if is_call => match &**obj {
                CppExpr::Ident(class_name) if is_instance_class_name(class_name) => {
                    Some((class_name.clone(), member.clone()))
                },
                _ => None,
            },
            _ => None,
        };
        if let Some((class_name, member)) = member_tpl_owner {
            let mut qname = format!("{class_name}::{member}");
            if std::env::var("DCC_TPL_DEBUG").is_ok() {
                eprintln!(
                    "[tpl] d376-call class={} member={} direct={} base={:?}",
                    class_name,
                    member,
                    self.reg.has_template_named(&qname),
                    self.member_template_owner_via_bases(&class_name, &member)
                );
            }
            // D282 第二半 [class.member.lookup]/2: 成员模板可能定义在**基类**里 ——
            // `is_a_helper<T>` 的 `cast` 就来自依赖基类 `reinterpret_is_a_helper<T>`
            // (`gcc/is-a.h:172-197`)。基类若是模板实例, 候选键就是**那枚基实例**的名字:
            // 实体归属于定义它的类, 不按派生名再登记一份 (同一函数两枚实例正是 D268
            // 钉住的「一特化一实体」红线)。找不到就原样交回既有路径。
            if !self.reg.has_template_named(&qname) {
                match self.member_template_owner_via_bases(&class_name, &member) {
                    Some(owner) => qname = format!("{owner}::{member}"),
                    None => {
                        // D204: 基类实例常在派生实例之后才成体, 调用点走查恰好卡在
                        // 中间那一格。记一条需求, 结算轮 (全部实例产出之后) 重判;
                        // 此刻照旧原样交回, 绝不猜属主。
                        self.deferred_static_member_tpl = true;
                        return;
                    },
                }
            }
            let mut arg_tys: Vec<MangleType> = Vec::with_capacity(args.len());
            for a in args.iter() {
                // D223: 与上面两支同法 —— 别名必须先折成具体类型再去推, 否则
                // `typedef B * bptr` 的实参以裸别名身份永不与 `U *` 合一。
                match self.infer_call_arg_ty_deduce(a) {
                    Some(t) => arg_tys.push(self.resolve_member_aliases(
                        &t,
                        &alias_scope,
                        ALIAS_RESOLVE_DEPTH,
                    )),
                    None => {
                        if std::env::var("DCC_TPL_DEBUG").is_ok() {
                            eprintln!("[tpl] d282 arg-infer-fail qname={qname} arg={a:?}");
                        }
                        return;
                    },
                }
            }
            let Some((idx, resolved)) = self.reg.deduce_for_call(&qname, &arg_tys) else {
                if std::env::var("DCC_TPL_DEBUG").is_ok() {
                    eprintln!(
                        "[tpl] d282 deduce-fail qname={qname} args={:?}",
                        arg_tys
                            .iter()
                            .map(crate::cpp::template::type_key)
                            .collect::<Vec<_>>()
                    );
                }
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
            *f = CppExpr::Ident(folded_fn_inst_c_name(&self.reg, qname, idx, &resolved));
            return;
        }
        // (d) D426 [class.members]/1 + [temp.decls]/1.2: **值对象**上的成员模板调用
        // `s.f (4)` / `p->f (x)`。成员模板在 sema 没有符号 (`CppDecl::Template` 不建
        // 符号), 调用点因此只剩 `member 'f' not found` 一条死路。落法与构造模板同形:
        // 把这一枚特化**物化成具体的成员函数放进宿主类体**, 被调名**一字不改** ——
        // sema 的成员查找按短名 `f` 选到那枚特化, 发射形状与手写的成员函数完全同形,
        // 不需要为「模板实例」开第二条调用决议。请求记进 `member_demands`, 结算晚于
        // 全部实例类产出 (D413 那条纪律: `T<int> t; t.f (4)` 的类体此刻还没产出)。
        //
        // 静态成员模板的限定形 (`S::f (4)`) 由上面 (c) 独占 —— 那一路没有 `this`,
        // 按自由函数发出即可; 这里只收**对象表达式**那一形, 两支互不重叠。
        let value_member_call: Option<(String, String, Option<(Vec<MangleType>, bool)>)> =
            match &*f {
                CppExpr::Member(obj, member) | CppExpr::PtrMember(obj, member) if is_call => {
                    match &**obj {
                        // 实例类名 (`__dcc_template_…`) 是 (c) 的折形, 不在这里重判。
                        CppExpr::Ident(class_name) if is_instance_class_name(class_name) => None,
                        _ => infer_expr_ty(obj, &self.env)
                            .and_then(|t| self.object_class_name(&t))
                            .map(|c| (c, member.clone(), None)),
                    }
                },
                // D618 [temp.arg.explicit]/1: 成员名后带**显式**实参表时, 请求点交出的
                // 是已给定的实参而不是一次推导 —— 物化后把被调名改回普通的
                // `Member` / `PtrMember` (D426 的落法: 特化长在宿主类体里, 名字不变),
                // 下游 sema 只看见一枚普通成员函数, 不另开第二条调用决议。
                CppExpr::MemberTemplate {
                    obj,
                    name,
                    args: targs,
                    is_arrow,
                } if is_call => match &**obj {
                    CppExpr::Ident(class_name) if is_instance_class_name(class_name) => None,
                    _ => infer_expr_ty(obj, &self.env)
                        .and_then(|t| self.object_class_name(&t))
                        .map(|c| (c, name.clone(), Some((targs.clone(), *is_arrow)))),
                },
                _ => None,
            };
        if let Some((class_name, member, explicit)) = value_member_call {
            match explicit {
                None => {
                    self.record_member_demand(&class_name, &member, args, &alias_scope);
                },
                Some((targs, is_arrow)) => {
                    if self.record_member_demand_explicit(
                        &class_name,
                        &member,
                        &targs,
                        args,
                        &alias_scope,
                        false,
                    ) {
                        if let CppExpr::MemberTemplate { obj, .. } = &*f {
                            let obj = obj.clone();
                            *f = if is_arrow {
                                CppExpr::PtrMember(obj, member)
                            } else {
                                CppExpr::Member(obj, member)
                            };
                        }
                    } else if let CppExpr::MemberTemplate { obj, .. } = &*f {
                        // D618 关门: 这一格与普通登记失败不同 —— 非模板同签名的
                        // 兄弟成员会让 sema 的普通决议挑错支 (`D622` 红线), 所以
                        // **保留** template-id 原形, 由 sema 如实硬错; 剥掉实参表
                        // 就会静默落到那枚非模板成员上 (实测读 4 / g++ 5)。
                        if std::mem::take(&mut self.d618_closed_door) {
                            return;
                        }
                        // D1176: 登记失败时也要剥掉 `<显式实参>`。留在 AST 里的
                        // `MemberTemplate` 到 sema 只是一句不可读的
                        // `unsupported expression kind`; 剥成普通成员访问后,
                        // 有非模板重载就正常决议, 没有就如实报 `member not found`。
                        let obj = obj.clone();
                        *f = if is_arrow {
                            CppExpr::PtrMember(obj, member)
                        } else {
                            CppExpr::Member(obj, member)
                        };
                    }
                },
            }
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
                    // D1078: **命名空间**限定的调用 —— 使用点已经指明了是哪个命名空间,
                    // 所以候选的身份就是**限定名** (`std::max`), 不是短名 (`max`)。
                    //
                    // 旧行为一律取短名, 于是候选集靠 `canonical_name` 反查短名: 短名在
                    // **多个**命名空间里都有同名模板时, 那座反查按 D268 的「跨命名空间
                    // 歧义不猜」返回短名本身 ⇒ 候选集为空 ⇒ 调用点不被单态化 ⇒ 模板名
                    // 原样留给 sema 的限定名查找 (那里只认 Function/Variable 符号) ⇒
                    // `'max' not found in qualified name (完整路径 std::)`
                    // (实测 GCC `gcc/text-art/table.h:65`:
                    // `m_requirements[idx] = std::max (m_requirements[idx], amount);` ——
                    // 本 TU 里 `std::max` (替身头 `<bits/stl_algobase.h>`) 与
                    // `gcc/innt.h` 的 `wi::max` 并存, 短名因此有两条前缀)。
                    //
                    // 修法: 限定名**本身**就是使用点给出的身份 ([basic.lookup.qual]/1:
                    // `std::max` 指着 std 里那一枚), 注册表里确实有 `std::max` 时直接
                    // 用它; 注册表只按**短名**登记 (老路径) 时才退回短名 —— 两条形态
                    // 各自走既有真源 (`canonical_name` 的归一), 不新增第三套身份判定。
                    if self.reg.has_template_named(&qname) {
                        qname
                    } else {
                        n.clone()
                    }
                }
            },
            _ => return,
        };
        // D374 [basic.lookup.unqual]/6: 未限定调用名的查找起点是**当前作用域**。
        // 函数模板实例的体落在顶层, 而模板定义在命名空间/类里 —— 体里
        // `get_binary_precision (x, y)` 指的是 `wi::get_binary_precision`
        // (它在 GCC 头里只以限定名登记), 裸名查候选表必空, 调用原样掉进 sema
        // 就是 `undeclared identifier`。逐级外扩 (class/ns -> 外层 ns -> 全局),
        // 命中模板就按限定名走下面的推导; 都不命中则维持原样 (全局裸名那条路)。
        let mut name = name;
        if matches!(&*f, CppExpr::Ident(_)) {
            if let Some(ns) = self.fn_lookup_ns.clone() {
                let mut scope: Option<&str> = Some(ns.as_str());
                while let Some(s) = scope {
                    let q = format!("{s}::{name}");
                    if self.reg.has_template_named(&q) {
                        name = q;
                        break;
                    }
                    scope = s.rfind("::").map(|i| &s[..i]);
                }
            }
        }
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
        // 非模板名: 让 sema 的常规重载决议接手。
        //
        // D374 [over.match.best]/2: 同名普通函数存在时**不再无条件交棒**。普通函数
        // 只在转换序列不劣时胜出; 实测 `GET_MODE_PRECISION (scalar_int_mode)`
        // (gcc/machmode.h:1023) 的普通重载形参是 `machine_mode`, 实参只能经
        // `operator machine_mode()` (用户定义转换) 绑定, 而 `const T &` 模板按
        // 恒等绑定胜出 (其返回类型 `if_nonpoly<T::measurement_type>::type`
        // 正是 `unsigned short`)。交棒 sema 会选中普通重载得到 poly_uint16,
        // 下游 `<= HOST_BITS_PER_WIDE_INT` 只能报转换失败。判据见
        // [`Self::plain_overload_not_worse`], 在推导/依赖判定之后执行。
        if !self.reg.has_template_named(&name) {
            if std::env::var("DCC_TPL_DEBUG").is_ok() {
                eprintln!("[tpl] b-skip name={} tpl=false", name);
            }
            return;
        }
        let mut tys: Vec<MangleType> = Vec::with_capacity(args.len());
        for (i, a) in args.iter().enumerate() {
            match self.infer_call_arg_ty_deduce(a) {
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
        // D374 [over.match.best]/2: 推导已成功 (模板按形参做了恒等绑定)。若存在一枚
        // 同元数普通重载每个位置都能精确/不确定地绑定, 普通函数不劣 -> 交回 sema;
        // 所有同元数普通重载都至少有一处**明确更差** (类与类/类与非类之间的用户
        // 定义或跨类型转换) 时模板胜出。判不出 (无同元数重载、依赖名) 一律交回。
        if self.env.plain_fns.contains(&name)
            && self.plain_overload_not_worse(&name, &tys, &alias_scope)
        {
            if std::env::var("DCC_TPL_DEBUG").is_ok() {
                eprintln!(
                    "[tpl] b-plain-wins name={} args=[{}]",
                    name,
                    tys.iter().map(crate::cpp::template::type_key).collect::<Vec<_>>().join(",")
                );
            }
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
                if d.len() == nparams && d[args.len()..].iter().all(|x| x.has_leaf()) {
                    // 上方守卫已确证该段全带叶子, 直取 (语义不变)。
                    for e in d[args.len()..].iter().filter_map(|x| x.leaf.as_ref()) {
                        args.push(e.clone());
                    }
                }
            }
        }
        let canon = self.reg.canonical_name(&name);
        let name = canon.as_str();
        // D1094: 这里**不再**需要任何"占位推导"守卫。
        //
        // D1092 曾在这里加过一格「推导出的实参全是本模板自己的形参名 ⇒ 不物化实例」的
        // 守卫, 那个诊断是**错的**, 已按 D1094 撤掉:
        //
        //   * 误判面: GCC `gcc/sort.cc:264-268` 的 `gcc_qsort` (普通函数) 里
        //     `sort_ctx c = {…}; mergesort (base, &c, n, base, (char *)buf);` 推出的
        //     `sort_ctx` 是**那个 struct** (`gcc/sort.cc:50`), 不是形参 —— 守卫按
        //     「同名即形参」把它当成占位 ⇒ **合法的实例化请求被跳过** ⇒
        //     `undeclared identifier: mergesort (使用点: gcc_qsort)`。
        //
        //   * 原诊断也不成立: 源模板**声明**的体根本不参与单态化 —— 模板声明项收集到
        //     0 条引用 (`DCC_TPL_DEBUG` 的 `refs item#src template netsort n=0`),
        //     所以「体内递归调用推出占位实例」这件事在本仓库**从未发生**。
        //     真正出错的是**实例体**: `mergesort<sort_ctx>` 的体里 `netsort (in, c)`
        //     推出的 `sort_ctx` 被依赖上界误判成"还是形参" ⇒ 不单态化 ——
        //     那一格已在 `fn_inst_dep` 的**代入闭合**判据上修掉 (见该处 D1094)。
        self.ensure_fn_instance(name, idx, &resolved);
        *f = CppExpr::Ident(folded_fn_inst_c_name(&self.reg, name, idx, &resolved));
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
        // D374: 同名普通函数在这张表里看不到 (注册表只收模板), 但 sema 的符号表
        // 看得见。实测 `sext_hwi (r_long, uint)` (gcc/wide-int.h:866): 普通重载
        // `sext_hwi (long, unsigned)` 精确匹配, poly-int.h 的模板推导失败 —— 若在
        // 这里记硬错, 调用点根本到不了 sema 的常规决议。有普通候选就交回它。
        if self.env.plain_fns.contains(name) {
            return;
        }
        if !self.reg.only_fn_templates_named(name) {
            return;
        }
        // D(opts-diagnostic): 限定名 (类成员) 的重载集里, 非模板成员函数不在
        // `self.templates` / `plain_fns` 两张表里, 只在 sema 的类符号表里。
        // 这里若因"注册表里只见模板"就记硬错, 会误杀有非模板重载的成员调用
        // (实测 `pp_token_list::push_back` 有非模板 `push_back(unique_ptr<pp_token>)`,
        // 未登记 ⇒ 模板候选全排除被误判成无匹配函数)。成员调用交回 sema 决议。
        if name.contains("::") {
            return;
        }
        // D1106 [over.match.funcs]/1: 非限定成员调用 `set (...)` 的候选集同时含
        // **普通成员函数**与成员模板。注册表只收模板, `plain_fns` 只收自由普通函数 ——
        // 普通成员函数住在 sema 的类符号表里 (常在**基类**: `sarif_object::set` 的
        // 普通重载在 `json::object`)。模板候选全灭时这里若记硬错, 那枚合法的非模板
        // 重载根本没有机会参与决议 (实测 `gcc/diagnostic-format-sarif.cc:913`
        // `set ("properties", bag)` ⇒ 模板 `set(const char*, unique_ptr<JsonType>)`
        // 不可行、普通 `set(const char*, value*)` 可行, 却报「全部候选被剔除」)。
        // 交回判据用**同一条**基类链真源 (与成员模板属主共用 `class_and_bases`) ——
        // 不另写一份 BFS, 也不在这里替 sema 挑一枚。
        if let Some(cls) = self.env.class.as_deref() {
            if self.plain_member_in_hierarchy(cls, name) {
                return;
            }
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
            CppDecl::FreeFn { params, ret, body, name, .. } => {
                let prev = self.env.class.take();
                let prev_ret = self.cur_ret_ty.replace(ret.clone());
                // D374: 函数模板实例的体落在顶层, 但未限定调用的查找起点是模板
                // 定义所在的命名空间 (`wi::lts_p` 体里的 `get_binary_precision`)。
                let prev_ns = std::mem::take(&mut self.fn_lookup_ns);
                self.fn_lookup_ns = self.fn_inst_ns.get(name).cloned();
                let prev_outer = std::mem::take(&mut self.fn_outer_ns);
                self.fn_outer_ns = self.fn_inst_outer_ns.get(name).cloned();
                self.env.push_scope();
                for (n, t) in params.iter() {
                    self.env.declare(n.clone(), t.clone());
                }
                self.body(body);
                self.env.pop_scope();
                self.fn_lookup_ns = prev_ns;
                self.fn_outer_ns = prev_outer;
                self.cur_ret_ty = prev_ret;
                self.env.class = prev;
            },
            CppDecl::MemberFn {
                class,
                params,
                ret,
                body,
                is_const,
                ..
            } => {
                let cls = class.clone();
                let prev = self.env.class.replace(cls.clone());
                // D1077 [class.mem]/6: `*this` 的 cv = 当前成员函数是不是 const
                // 成员函数。数据成员按名访问时对象的 cv 要用它 (见
                // `TplEnv::member_object_const`)。
                let prev_fn_const = std::mem::replace(&mut self.env.cur_fn_is_const, *is_const);
                // D440: 成员函数体 (含函数模板实例体) 的依赖上界 = 所属实例类的
                // 模板形参名 + 项级语境 (函数模板自己那一份)。
                let prev_dep = std::mem::take(&mut self.ctx_dep_params);
                self.ctx_dep_params = prev_dep.clone();
                if let Some(p) = self.reg.instance_dep_params.get(&cls) {
                    self.ctx_dep_params.extend(p.iter().cloned());
                }
                let prev_ret = self.cur_ret_ty.replace(ret.clone());
                self.env.push_scope();
                for (n, t) in params.iter() {
                    self.env.declare(n.clone(), t.clone());
                }
                self.body(body);
                self.env.pop_scope();
                self.ctx_dep_params = prev_dep;
                self.cur_ret_ty = prev_ret;
                self.env.cur_fn_is_const = prev_fn_const;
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
                ret,
                body,
                ..
            } => {
                let prev = match class {
                    Some(c) => self.env.class.replace(c.clone()),
                    None => self.env.class.take(),
                };
                let prev_ret = self.cur_ret_ty.replace(ret.clone());
                self.env.push_scope();
                for (n, t) in params.iter() {
                    self.env.declare(n.clone(), t.clone());
                }
                self.body(body);
                self.env.pop_scope();
                self.cur_ret_ty = prev_ret;
                self.env.class = prev;
            },
            CppDecl::Ctor {
                class,
                params,
                inits,
                body,
                ..
            } => {
                // 构造没有返回类型：不清位的话，体里的 `return` 会拿着**上一层**函数的
                // 返回类型去问句（`cpp_const_eval` 的嵌套成员函数那一形）。
                let prev_ret = self.cur_ret_ty.take();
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
                // D413: mem-initializer 也是一个**构造请求点** —— `: s(x)` 要用 `S`
                // 的那一枚构造模板，与 `S s(x);` 那条局部声明同问，因此判据仍只在
                // `ensure_ctor_for_init` 一份；而「这一格落到哪个类」那一问现在一次答完
                // 成员、基类与委托三半 (那张表的本体见字段处的注释)，基类那一圈
                // (`: B(x)` / 依赖基类 `: storage(x)`) 与委托那一圈 (`: A(x)`, `D477`)
                // 都不再是空白。
                for entry in inits.iter() {
                    let Some(mty) = self
                        .init_target_tys
                        .get(&(class.clone(), entry.name.clone()))
                        .cloned()
                    else {
                        continue;
                    };
                    self.ensure_ctor_for_init(&mty, &entry.args);
                }
                self.body(body);
                self.env.pop_scope();
                self.cur_ret_ty = prev_ret;
                self.env.class = prev;
            },
            CppDecl::Dtor { class, body, .. } => {
                let prev = self.env.class.replace(class.clone());
                self.body(body);
                self.env.class = prev;
            },
            CppDecl::Class(c) => {
                let prev = self.env.class.replace(c.name.clone());
                // D440: 嵌套类仍能看到外层模板的形参 ([temp.local]); 实例类补上
                // 生成它的模板形参名作代入缺口兜底 (与项级语境同一份真源)。
                let prev_dep = std::mem::take(&mut self.ctx_dep_params);
                self.ctx_dep_params = prev_dep.clone();
                if let Some(p) = self.reg.instance_dep_params.get(&c.name) {
                    self.ctx_dep_params.extend(p.iter().cloned());
                }
                // D413: 成员的声明类型在这里是现成的 —— 先记下, 供 mem-initializer
                // 那一圈 (`CppDecl::Ctor` 臂) 把 `: s(x)` 的 `s` 认成类 `S`。
                for m in &c.members {
                    if let CppDecl::MemberVar { name, ty, .. } = m {
                        self.init_target_tys
                            .insert((c.name.clone(), name.clone()), ty.clone());
                    }
                }
                // D413: 基类那一半 (`: B(x)` / `: storage(x)`) 与成员同一张表、同一问句。
                // 这张表只用来回答「这条初始化落到哪个类」，查不中等于不发请求，
                // 所以限定名 (`: ns::Base(x)`) 落空不会把任何一形换红。
                for b in &c.bases {
                    let ty = match &b.template_args {
                        Some(args) => MangleType::Template {
                            name: b.name.clone(),
                            args: args.clone(),
                        },
                        None => MangleType::Class(b.name.clone()),
                    };
                    // 基类那一格要按**两种拼写**各记一遍，因为它们是同一条初始化落在同
                    // 一个子对象上：源里写 `: Base<int>(x)` 时 id 是书写名，而类模板实例的
                    // 类体里那条 mem-init 的 id 已被代入成注册名 (`: __dcc_template_Base_int
                    // (x)`，与 sema 的 `substitute_init_id` 同一条代入)。只记书写名时后者
                    // 查不中 ⇒ 不发请求，实测 `gw<stor<int>> xi (7L)` 停在
                    // `no matching function for call to '__dcc_template_stor_int::
                    // __dcc_template_stor_int(long &)' while initializing base
                    // '__dcc_template_stor_int'` —— 正是 generator 榜首那 22 枚 TU 的墙。
                    self.init_target_tys
                        .insert((c.name.clone(), b.name.clone()), ty.clone());
                    if let MangleType::Template { name, args } = &ty {
                        let inst = self.reg.declared_instance_name(name, args);
                        if inst != b.name {
                            self.init_target_tys
                                .insert((c.name.clone(), inst), ty);
                        }
                    }
                }
                // D477: 委托那一格 (`: A(x)` —— mem-initializer-id 就是本类自己,
                // [class.base.init]/9) 是同一条问句的**第三个来路**，从前这张表只有成员与
                // 基类两半，于是委托那一格的 id 查不中 ⇒ 一条构造请求都不发 ⇒ 被委托的那枚
                // **成员模板**构造永不适化 ⇒ sema 的 `plan_ctor_args` 只能读到没有它的候选表
                // (实测 `template<typename T> A (int k, const T &x) : A (x) {}` 停在
                // `no matching function for call to '__dcc_template_A_n1_int::…(int &)'
                // while initializing delegating constructor`，而把委托目标换成**非模板**构造
                // 同形就过 —— 语料 `gcc/poly-int.h:453-456` 那条委托链的榜首 13 枚 TU 即此)。
                // id 的拼写两条都覆盖：实例类体里那条 mem-init 的 id 已被代入成注册名
                // (`entry.name == c.name == "__dcc_template_A_n1_int"`，实测 `DCC_TPL_BODY`
                // 交回的 `inits[0].name`)，模板**定义**里两半都还是 `A`。
                self.init_target_tys
                    .insert((c.name.clone(), c.name.clone()), MangleType::Class(c.name.clone()));
                // D288: 类体是完整类上下文 ([class.mem]/7) —— 嵌套类不重复置位,
                // 因为要后移的只是「最外层那个顶层声明之后」这一格。
                let prev_ctx = std::mem::replace(&mut self.in_class_ctx, true);
                // D376: 类模板实例发射在定义命名空间之外时, 成员体里的未限定名
                // 同样要按定义处补限定 (实例类名 -> 主模板命名空间)。
                let prev_outer = std::mem::take(&mut self.fn_outer_ns);
                self.fn_outer_ns = self.fn_inst_outer_ns.get(&c.name).cloned();
                // D(emit-order): 记下本类体引入的**嵌套类型名** —— 成员类型里的模板 id
                // 若拿它们当实参, 就是在类体闭合前实例化一枚「顶层找不到那个嵌套类型」
                // 的实例 (见 [`Self::cur_class_nested_types`] 的注释)。
                //
                // D1055: 这张表里存的是**同一枚嵌套类型的所有拼写** (短名 / 限定名 /
                // 平铺名), 不是只有短名 —— 护栏按名字比对, 而模板实参那一侧记的
                // 往往**不是短名**: 实测 `gcc/diagnostic.h` 的
                // `auto_vec<urlifier_stack_node> *m_urlifier_stack;` 发出的实例请求是
                // `auto_vec<diagnostic_context_urlifier_stack_node,n0>`
                // (`DCC_TPL_DEBUG` 实测) ⇒ 护栏拿**短名**比对就 **miss** ⇒ 请求在
                // 类体内部照发 ⇒ 实例落在顶层、那里找不到那个嵌套类 ⇒
                // `invalid use of incomplete type 'urlifier_stack_node'`。
                let prev_nested = std::mem::replace(
                    &mut self.cur_class_nested_types,
                    Self::nested_type_spellings(c, &Self::nested_type_names(c)),
                );
                for m in c.members.iter_mut() {
                    self.decl(m);
                }
                self.cur_class_nested_types = prev_nested;
                self.fn_outer_ns = prev_outer;
                self.in_class_ctx = prev_ctx;
                self.ctx_dep_params = prev_dep;
                self.env.class = prev;
            },
            CppDecl::Namespace { name, body, .. }
            | CppDecl::InlineNamespace { name, body, .. } => {
                // D374: 词法上就在命名空间里的函数 (非模板定义、模板定义体) 也需要
                // 同一条未限定名字查找起点。
                let prev_ns = std::mem::take(&mut self.fn_lookup_ns);
                self.fn_lookup_ns = match (prev_ns.as_deref(), name.as_deref()) {
                    (Some(p), Some(n)) => Some(format!("{p}::{n}")),
                    (Some(p), None) => Some(p.to_string()),
                    (None, Some(n)) => Some(n.to_string()),
                    (None, None) => None,
                };
                // D(opts-diagnostic): 维护**命名空间链** —— 与收集侧
                // ([`RefSink::enter_ns_child`], 同一口径: 命名空间名 + 该子声明在
                // 体内的下标, 模板声明不占位) 同一条路。
                //
                // 为什么这一格必须有: 函数模板实例的**声明**必须落在它的**使用点**
                // 之前 —— 自由函数体是 sema 第 2 遍就地构建的
                // (`gcc::diagnostics_output_spec::parse` 调 `::make_unique<…>`),
                // 那时命名空间节点还没进门, 节点**之后**才声明的实例根本看不见
                // (`undeclared identifier: __dcc_tplfn_make_unique_…`)。
                //
                // 而这枚实例的**体**又要用到命名空间内定义的类
                // (`std::unique_ptr<scheme_name_and_params>`), 那枚类实例同样落在
                // 这个命名空间里 —— 两枚都在命名空间内, 才谈得上「类在前、函数在后」
                // (D250) 这条定序。
                //
                // 没有链时, 函数实例一律落在**顶层**: 顶层是全局作用域, 声明可见性
                // 没问题, 但它引用的命名空间内类型在那一刻还不完整
                // (`invalid use of incomplete type`)。有链时两者落在同一处, 顺序由
                // 依赖边定。
                let ns_name = name.clone().unwrap_or_default();
                let mut local = 0usize;
                for inner in body.iter_mut() {
                    if !ns_name.is_empty() {
                        self.point.ns.push((ns_name.clone(), local));
                    }
                    self.decl(inner);
                    if !ns_name.is_empty() {
                        self.point.ns.pop();
                    }
                    if !is_template_like_decl(inner) {
                        local += 1;
                    }
                }
                self.fn_lookup_ns = prev_ns;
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
                    self.ensure_ctor_for_init(ty, std::slice::from_ref(e));
                }
                let (n, t) = (name.clone(), ty.clone());
                self.env.globals.insert(n, t);
            },
            // D(emit-order): 成员的**声明类型**里也可能有类模板 id ——
            // `std::vector<std::string> m_kvs;` / `T (*fn) ();` / `hash_map<K,V> m;`。
            //
            // 收集侧 ([`collect_template_refs_from_decl`]) 有 MemberVar / MemberFn 两臂,
            // **重写侧此前没有**: 成员声明走到 `_ => {}` 就没了 —— 于是「谁先谁后」的
            // 依赖边只登记了**顶层声明**与**表达式**里的模板 id, 成员类型里的那一份
            // **漏登记**: 属主类先发射, 成员类型的实例后发射 ⇒ sema 按序建类时字段类型
            // 还不完整 (`invalid use of incomplete type '__dcc_template_hash_map_…'`,
            // 实测 `gcc/opts-diagnostic.cc` 的 `scheme_name_and_params::m_kvs`)。
            //
            // 补法与 D203 那一臂 (成员访问的对象是模板实例) 同一真源:
            // [`Self::instantiate_class_ref`] —— 它既登记实例, 也记「被依赖者在前」
            // 那条边。
            CppDecl::MemberVar { ty, .. } => {
                self.request_member_type_instances(ty);
            },
            CppDecl::MemberFn { ret, params, .. } => {
                self.request_member_type_instances(ret);
                for (_, pty) in params.iter() {
                    self.request_member_type_instances(pty);
                }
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
            // D413 [dcl.init.return]: `return e;` 与 `S s = e;` 是同一次初始化 —— 目标类型
            // 是函数的返回类型，而它**不在 `e` 里**，所以这一圈要问 `cur_ret_ty`。
            // 实测修前两形都不问：`S g(){ return 4; }` 停在
            // `conversion from 'int' to non-scalar type 'S' in return`，而
            // `S g(int x){ return S(x); }` 更坏 —— **rc=0 交 0**（g++ `12`）。
            CppStmt::Return(Some(e)) | CppStmt::CoReturn(Some(e)) => {
                self.expr(e);
                if std::env::var("DCC_TPL_DEBUG").is_ok() {
                    // D466 仪器: 「这一圈进没进」必须先于「问了什么」能读到 ——
                    // `p3` 那一形四处退出全都没打印，唯一的解释是根本没进这一圈。
                    eprintln!(
                        "[tpl] ctorret ret={:?} expr={}",
                        self.cur_ret_ty,
                        dbg_expr_head(e)
                    );
                }
                match self.cur_ret_ty.clone() {
                    Some(rt) => self.ensure_ctor_for_init(&rt, std::slice::from_ref(e)),
                    // D466 仪器: 第五处静默出口在**调用方** —— 返回类型没记着时这一圈
                    // 根本不问，而外面的读数是「需求表里没有这一条」，看不出区别。
                    None => {
                        if std::env::var("DCC_TPL_DEBUG").is_ok() {
                            eprintln!("[tpl] ctorwhy why=return_without_retty expr={}", dbg_expr_head(e));
                        }
                    },
                }
            },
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
            // G(opts-diagnostic): 重写走查器一侧的 range-based for。与 `For` 同一口径:
            // 循环变量声明 / 范围表达式 / 循环体都要走 `stmt`/`expr`/`body`, 否则整个
            // RangeFor 落 `_ => {}` 被静默吞掉, 体内调用 (`parse_enum_value<…>(…)`)
            // 不经 `fn_call_site` 单态化 → `TemplateIdent` 原样留给 sema →
            // `undeclared template identifier: …::parse_enum_value`。与收集端
            // `collect_template_refs_from_stmt` 的 RangeFor 臂成对 (同一形状的两趟)。
            CppStmt::RangeFor {
                decl,
                range_expr,
                body,
                ..
            } => {
                self.env.push_scope();
                // D1113: parser 的 range-for 循环变量 init 恒为 None (脱糖交给
                // sema), 所以 `self.stmt(decl)` 里的 `deduce_local_auto` 推不出
                // `auto&& e` ⇒ env 里它停在 `RvalueReference(Auto)` ⇒ 体内
                // `std::move(e)` 实参推导失败 (`table.cc` / `diagnostic-format-json.cc`)。
                // 这里在声明后补一次: 从 range_expr 的 `begin()` 返回类型取元素型,
                // 覆盖循环变量的类型。只对仍含 Auto 的变量动手, 显式类型照旧。
                self.expr(range_expr);
                let elem = infer_expr_ty(range_expr, &self.env)
                    .and_then(|rt| {
                        let owner = class_owner_of(&member_object_ty(self.env.fold_typedef(&rt)), &self.env)?;
                        self.env.class_mfns.get(&owner)?.get("begin").cloned()
                    })
                    .map(|bt| match bt {
                        MangleType::Pointer { to, .. } | MangleType::Reference { to, .. }
                        | MangleType::RvalueReference { to, .. } => *to,
                        other => other,
                    });
                let loop_name = match &**decl {
                    CppStmt::LocalVar { name, .. } => Some(name.clone()),
                    _ => None,
                };
                self.stmt(decl);
                if let (Some(name), Some(elem)) = (loop_name, elem) {
                    if let Some(cur) = self.env.lookup(&name) {
                        if matches!(cur, MangleType::Auto
                            | MangleType::RvalueReference { .. }
                            | MangleType::Reference { .. })
                        {
                            self.env.declare(name, elem);
                        }
                    }
                }
                self.body(body);
                self.env.pop_scope();
            },
            CppStmt::Block(b) => self.body(b),
            CppStmt::ThisMember(_, inner) => self.stmt(inner),
            CppStmt::Labeled { stmt, .. } => self.stmt(stmt),
            CppStmt::LocalVar {
                ty,
                name,
                init,
                is_const,
                qual_path,
                ..
            }
            | CppStmt::StaticLocal {
                ty,
                name,
                init,
                is_const,
                qual_path,
                ..
            } => {
                // D1102: 属主走**平行通道** —— 源上写的是 `canvas::size_t` 这一类
                // **限定写的类成员 typedef**, 而 AST 里的拼写是末段裸名 (D612) ⇒
                // 裸名折叠只会命中**全局** `size_t` (`unsigned long`)。
                // 这里把**基类名**换成限定形态, 让别名折叠按 (属主, 成员) 两段式走
                // 类成员 typedef 那张表 (`class_typedefs`)。
                let ty_qualified = match qual_path.as_deref() {
                    Some(q) if q.contains("::") && self.env.member_alias_target(q).is_some() =>
                        crate::cpp::mangle::qualify_base_class_name(ty, Some(q)),
                    _ => ty.clone(),
                };
                let ty = &ty_qualified;
                if let Some(e) = init {
                    self.expr(e);
                    self.ensure_ctor_for_init(ty, std::slice::from_ref(e));
                }
                let (n, t) = (name.clone(), self.deduce_local_auto(ty, init.as_ref()));
                self.env.declare(n.clone(), t);
                // D1077 [dcl.type.cv]/1: 局部对象自身的 cv (成员运算符的 const /
                // 非 const 两版靠这一位筛)。
                self.env.declare_const(&n, *is_const);
            },
            CppStmt::LocalVarList { spec, declarators } => {
                // 一条声明里的每个 declarator 都必须各自登记名字与类型, 不能只认
                // 第一个 —— 否则 `int a = 0, b = 1;` 里的 `b` 在后续查找中失踪。
                // 类型是共享 decl-specifier 叠加**它自己的** `*`/`&`/`[N]` 层级。
                for d in declarators.iter_mut() {
                    let d_ty = d.full_ty(spec);
                    if let Some(e) = &mut d.init {
                        self.expr(e);
                        self.ensure_ctor_for_init(&d_ty, std::slice::from_ref(e));
                    }
                }
                let declared: Vec<(String, MangleType)> = declarators
                    .iter()
                    .map(|d| {
                        let t = d.full_ty(spec);
                        (d.name.clone(), self.deduce_local_auto(&t, d.init.as_ref()))
                    })
                    .collect();
                for (n, t) in declared {
                    self.env.declare(n.clone(), t);
                    // D1077: 声明头里的 `const` 落在 decl-specifier 上
                    // ([dcl.decl]/3: 声明子的 cv 与说明符的 cv 分属两层), 局部对象
                    // 自身的 cv 就是这一位。
                    self.env.declare_const(&n, spec.is_const);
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

    /// D(opts-diagnostic) [dcl.spec.auto]/6: `auto x = init;` 的类型由初值推导。
    ///
    /// 少了这一格, 局部变量的类型就停在 `auto` 上 ⇒ 紧接着的
    /// `std::move (sink)` 按 `auto` 去实例化 (`std::move<auto>`) ⇒ 那枚实例的
    /// 形参类型是 `auto` ⇒ sema 撞 `unsupported type: Auto`
    /// (实测 `gcc/opts-diagnostic.cc` 的 `handle_OPT_fdiagnostics_add_output_`:
    /// `auto sink = factory.make_sink (…)`)。
    ///
    /// 推不出来就**保持 `auto`** —— 诚实的不匹配, 不是猜。
    fn deduce_local_auto(&self, ty: &MangleType, init: Option<&CppExpr>) -> MangleType {
        match ty {
            MangleType::Auto => match init.and_then(|e| infer_expr_ty(e, &self.env)) {
                Some(t) => peel_refs_for_fold(t),
                None => ty.clone(),
            },
            MangleType::Qualified { cv, to } if matches!(**to, MangleType::Auto) => {
                match init.and_then(|e| infer_expr_ty(e, &self.env)) {
                    Some(t) => MangleType::qualified(*cv, Box::new(peel_refs_for_fold(t))),
                    None => ty.clone(),
                }
            },
            // D1111: range-for 的 `auto&& result = *__begin` —— 引用形 auto
            // 过去一律不猜 ⇒ `std::move (result)` 被推成 `std::move<auto>`,
            // 形参停在 Auto ⇒ sema 报 `unsupported type: Auto` (实测
            // diagnostic-format-json.cc:314 的 move_to/flush)。
            // 转发引用按 [dcl.type.auto.deduct]/3: 左值绑 `T&`, 右值绑 `T&&`;
            // 坍缩交给 MangleType::lref_cv/rref_cv 唯一真源。
            _ => ty.clone(),
        }
    }

    /// D374 [over.match.oper]/2 + [over.match.oper]/3.2: 二元表达式在 sema 里只有
    /// 「成员运算符 + 符号表里的非模板函数」这一份候选集, **函数模板**根本不在其中
    /// (`try_binary_operator_overload` 的步 2 走 `lookup_unqualified`)。于是
    /// `mode_to_bits () * 8` 这类「类 × 标量」的运算落到内建候选上, sema 报
    /// `cannot convert '<类>' to 'int' in built-in operator operand` —— generator
    /// 24/26 只 TU 的首错即此。
    ///
    /// 修法与函数模板调用点同一条路: 在 sema **之前**把表达式改写成对单态化实例的
    /// 普通调用 (`operator*` 的特化就是一个 `FreeFn`, 见 [`rename_tpl_fn_inst`])。
    ///
    /// 三条守卫, 各有实测理由:
    /// * `in_template_body`: 源模板体里的操作数还是形参, 推不出类型; 实例体那一遍
    ///   (`in_template_body=false`) 会接手, 等价且只做一次。
    /// * 左侧类是**非 const 成员运算符**的宿主: sema 的候选集能自己处理, 不许抢
    ///   ([over.match.oper]/3.2 的成员候选优先于非成员候选)。
    /// * 两侧都不是类类型: 内建运算优先, 改写只会把标量运算变成函数调用。
    /// D374: 可被**非成员运算符模板**接管的二元运算符 → 与 sema 符号名同一编码
    /// (`Operator::encode_name`, 见 sema 的 `overload_op_name`)。
    ///
    /// 只收「纯二元」那批: 赋值家族在 sema 里有写入语义与只读存储判据
    /// ([expr.ass]), 改写成普通调用会把这两条一起绕开; 下标是成员运算符的专属轴
    /// ([over.sub], 由 `member_operator_ret` / sema 处理); `&&` / `||` 不可重载。
    fn binop_tpl_op_code(op: crate::cpp::parser::BinOpKind) -> Option<&'static str> {
        use crate::cpp::mangle::Operator as O;
        use crate::cpp::parser::BinOpKind as B;
        let o = match op {
            B::Add => O::Add,
            B::Sub => O::Sub,
            B::Mul => O::Mul,
            B::Div => O::Div,
            B::Mod => O::Mod,
            B::Shl => O::Shl,
            B::Shr => O::Shr,
            B::And => O::And,
            B::Or => O::Or,
            B::Xor => O::Xor,
            B::EqEq => O::Eq,
            B::Ne => O::Ne,
            B::Lt => O::Lt,
            B::Le => O::Le,
            B::Gt => O::Gt,
            B::Ge => O::Ge,
            _ => return None,
        };
        Some(o.encode_name())
    }

    fn binop_tpl_site(
        &mut self,
        op: crate::cpp::parser::BinOpKind,
        l: &CppExpr,
        r: &CppExpr,
    ) -> Option<CppExpr> {
        if self.in_template_body {
            return None;
        }
        let dbg = std::env::var_os("DCC_TPL_DEBUG").is_some();
        let code = Self::binop_tpl_op_code(op)?;
        let sym_name = format!("operator{code}");
        // 有同名非模板函数 ⇒ 交回 sema 的常规重载决议 (非模板优先).
        if !self.reg.has_template_named(&sym_name) || self.env.plain_fns.contains(&sym_name) {
            if dbg {
                eprintln!(
                    "[tpl] binop-skip {sym_name} tpl={} plain={}",
                    self.reg.has_template_named(&sym_name),
                    self.env.plain_fns.contains(&sym_name)
                );
            }
            return None;
        }
        // D374: 运算符模板必须已在**使用点之前**声明。注册表收的是全 TU 的模板,
        // 对声明顺序一无所知; 不过这一闸, 使用点早于声明点的表达式 (dcc 自己
        // stdlib 预置头里的 `std::align` 就是这种位置) 会被改写成对一枚此刻还
        // 不可见的实例的调用 —— sema 只能报 `undeclared identifier`。锚点与
        // `collect_templates` / `inst_point` 同一坐标系 (非模板顶层声明下标)。
        let anchor = self.reg.anchor_of(&sym_name);
        if anchor > self.point.top {
            if dbg {
                eprintln!(
                    "[tpl] binop-skip {sym_name} not-yet-declared anchor={anchor} top={}",
                    self.point.top
                );
            }
            return None;
        }
        let (lt0, rt0) = (self.infer_call_arg_ty(l), self.infer_call_arg_ty(r));
        let (Some(lt0), Some(rt0)) = (lt0, rt0) else {
            if dbg {
                eprintln!("[tpl] binop-skip {sym_name} infer-fail l={l:?} r={r:?}");
            }
            return None;
        };
        let lt = fold_operand_core(&self.env, &lt0);
        let rt = fold_operand_core(&self.env, &rt0);
        // D374: 只要有一侧是**枚举**, 就不走运算符模板 —— gcc 头里的枚举比较
        // (含「枚举 vs 带 `operator machine_mode()` 的包装类」) 在 g++ 里由内建
        // 运算符经整型提升/用户转换胜出, 模板候选则因返回类型
        // `binary_traits<T1,T2>::predicate_result` 对枚举无特化而 SFINAE 落选。
        // dcc 的 `signature_is_viable` 只看签名里的名字在不在, 看不出这类
        // **偏特化缺席**, 于是会把模板判成可行 —— 实测把
        // `machine_mode != scalar_int_mode` 改写成 `wi::eq_p<…>` 实例后, 实例体
        // 里 `get_binary_precision` 在符号表里根本不存在 (gencheck.cc)。
        if self.env.is_enum_operand(&lt) || self.env.is_enum_operand(&rt) {
            return None;
        }
        if !ty_is_class_operand(&self.env, &lt) && !ty_is_class_operand(&self.env, &rt) {
            return None;
        }
        // 左侧类自己有同名成员运算符 ⇒ 那是 sema 的候选, 不改写.
        if class_has_member_op(&self.env, &lt, code) {
            return None;
        }
        let key = (
            code.to_string(),
            crate::cpp::template::type_key(&lt),
            crate::cpp::template::type_key(&rt),
        );
        let deduced = match self.binop_deduce_cache.get(&key) {
            Some(hit) => hit.clone(),
            None => {
                let got = self
                    .reg
                    .deduce_for_operator_call(&sym_name, &[lt.clone(), rt.clone()]);
                if dbg {
                    eprintln!(
                        "[tpl] binop {sym_name} l={} r={} -> {:?}",
                        key.1, key.2, got
                    );
                }
                self.binop_deduce_cache.insert(key, got.clone());
                got
            },
        };
        if dbg {
            let cands: Vec<String> = self
                .reg
                .call_candidates_named(&sym_name)
                .into_iter()
                .map(|(i, td)| format!("#{i}:{}<{}>", td.name, td.param_names.join(",")))
                .collect();
            eprintln!("[tpl] binop-cands {sym_name} -> [{}]", cands.join(", "));
        }
        let (idx, resolved) = deduced?;
        let canon = self.reg.canonical_name(&sym_name);
        let canon = canon.as_str();
        self.ensure_fn_instance(canon, idx, &resolved);
        Some(CppExpr::Call(
            Box::new(CppExpr::Ident(folded_fn_inst_c_name(
                &self.reg, canon, idx, &resolved,
            ))),
            vec![l.clone(), r.clone()],
        ))
    }

    /// D376: 实例体里未限定名要用的词法作用域链 (由内向外)。
    ///
    /// 两个来源: 类模板实例的外层命名空间 ([`Self::fn_outer_ns`]) 与登记名/词法
    /// `namespace` 给出的前缀 ([`Self::fn_lookup_ns`])。后者可能是实例类名
    /// (`__dcc_template_wi_int_traits_…`) —— 调用方用 `TplEnv::namespaces` 滤掉
    /// 不存在的词法层, 只按**真实命名空间**前缀改写。
    fn enclosing_ns_chain(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for ns in [self.fn_outer_ns.as_deref(), self.fn_lookup_ns.as_deref()]
            .into_iter()
            .flatten()
        {
            let mut cur = Some(ns);
            while let Some(p) = cur {
                if !p.is_empty() && !out.iter().any(|x| x == p) {
                    out.push(p.to_string());
                }
                cur = p.rfind("::").map(|i| &p[..i]);
            }
        }
        out
    }

    /// D376 [basic.lookup.unqual]/1 + [temp.local]/1: 实例体落在使用点, 体内
    /// **非依赖**的未限定名却属于模板定义处的作用域。是命名空间作用域的值
    /// (枚举量 / 变量 / 普通函数) 时改写成限定名; 局部/形参/类成员/模板形参
    /// 遮蔽时保持裸名 (词法层就是它)。
    fn qualified_ns_ident(&self, n: &str) -> Option<CppExpr> {
        if self.fn_lookup_ns.is_none() && self.fn_outer_ns.is_none() {
            return None;
        }
        if self.env.scopes.iter().rev().any(|s| s.contains_key(n))
            || self.ctx_dep_params.contains(n)
        {
            return None;
        }
        if let Some(cls) = &self.env.class {
            if self
                .env
                .class_fields
                .get(cls)
                .is_some_and(|f| f.contains_key(n))
                || self
                    .env
                    .class_member_names
                    .get(cls)
                    .is_some_and(|m| m.contains(n))
            {
                return None;
            }
        }
        for p in self.enclosing_ns_chain() {
            if !self.env.namespaces.contains(&p) {
                continue;
            }
            let q = format!("{p}::{n}");
            if self.env.enum_consts.contains_key(&q)
                || self.env.globals.contains_key(&q)
                || self.env.plain_fns.contains(&q)
            {
                return Some(CppExpr::QualifiedAccess(
                    p.split("::").map(str::to_string).collect(),
                    n.to_string(),
                ));
            }
        }
        None
    }

    /// D376: `QualifiedAccess` 首段是定义处命名空间里的类型/嵌套命名空间时补前缀。
    ///
    /// 实例体里 `S::v` 的 `S` 若是 `ns::S`, sema 的限定链从全局作用域起查首段,
    /// 找不到就是 `'S' not found in qualified name`。判据是**确认过存在**
    /// (`ns_types` / `namespaces`), 全局同名类不会被误改。
    fn qualify_ns_path(&self, path: &mut Vec<String>) {
        if path.is_empty() || (self.fn_lookup_ns.is_none() && self.fn_outer_ns.is_none()) {
            return;
        }
        let head = path[0].clone();
        for p in self.enclosing_ns_chain() {
            if !self.env.namespaces.contains(&p) {
                continue;
            }
            let q = format!("{p}::{head}");
            if self.env.ns_types.contains(&q) || self.env.namespaces.contains(&q) {
                let mut np: Vec<String> = p.split("::").map(str::to_string).collect();
                np.extend(path.iter().cloned());
                *path = np;
                return;
            }
        }
    }

    fn expr(&mut self, e: &mut CppExpr) {
        match e {
            CppExpr::Ident(n) => {
                let n = n.clone();
                if let Some(q) = self.qualified_ns_ident(&n) {
                    *e = q;
                }
            },
            CppExpr::QualifiedAccess(path, _) => self.qualify_ns_path(path),
            CppExpr::Call(f, args) => {                for a in args.iter_mut() {
                    self.expr(a);
                }
                // 先尝试把被调名当模板调用解析/改写, 再递归 callee 子表达式
                // (处理 `f(g(1))` 与 `obj.method()` 内嵌调用)
                self.fn_call_site(f, args, true);
                // D374: 实参交进类形参的隐式转换可能要用到构造模板的特化 ——
                // 这一步不碰调用点, 只把需求记进 `ctor_demands` (见
                // [`Self::request_call_arg_ctor_conversions`])。
                self.request_call_arg_ctor_conversions(f, args);
                self.expr(f);
            },
            CppExpr::BinOp(op, l, r) => {
                self.expr(l);
                self.expr(r);
                if let Some(call) = self.binop_tpl_site(*op, l, r) {
                    *e = call;
                }
            },
            CppExpr::UnaryOp(_, x) | CppExpr::Ref(x) | CppExpr::AddrOf(x) => self.expr(x),
            // D203: 成员访问的对象若是模板实例 (`m_reverse_map->getp` 的
            // `m_reverse_map : hash_map<const void*, mem_usage_pair<T>>*`), 其属主类必须登记 /
            // 发射, 否则成员函数调用点推不出类型、属主类永远 `incomplete`
            // (GCC `mem-stats.h` 的 `mem_alloc_description<T>` 用 `hash_map` 作成员正是这条)。
            // 与 `class_owner_of` / `field_of` 的属主查找同源: 剥指针层后见 `Template` 就登记。
            CppExpr::Member(o, _) | CppExpr::PtrMember(o, _) => {
                if let Some(MangleType::Template { name, args }) =
                    infer_expr_ty(o, &self.env).map(member_object_ty)
                {
                    let (n, a) = (name.clone(), args.clone());
                    self.instantiate_class_ref(&n, &a);
                }
                self.expr(o);
            },
            // D618: 非调用位的成员模板显式实参形 (`&s.f<int>` 之类) 没有请求点 ——
            // 只走查对象子表达式, 节点原样留给 sema 硬拒 (不静默降级)。
            CppExpr::MemberTemplate { obj, .. } => self.expr(obj),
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

/// D374: 操作数类型折到「核心类型」—— 先剥引用层, 再每剥一层都过一遍别名表。
///
/// `fold_typedef` 只折**顶层** `Class`; 形参 `size_t &` 的类型是
/// `Reference{Class("size_t")}`, 它折不动, 而 [`ty_is_class_operand`] 会沿引用
/// 钻进去把 `size_t` 当类 —— 实测 dcc 预置头 `std::align` 的
/// `space >= size + diff` (`space` 是 `size_t &`) 因此被改写成调用
/// `operator>=<ulong, ulong>` 模板实例 (真源 `gcc/wide-int.h` 的全局
/// `SIGNED_BINARY_PREDICATE`), 而该模板在使用点之后才声明。标量操作数上
/// [over.match.oper]/1 只考虑内建候选, 这条改写从根上就不该发生。
fn fold_operand_core(env: &TplEnv, t: &MangleType) -> MangleType {
    let mut cur = env.fold_typedef(t);
    loop {
        match cur {
            MangleType::Reference { to, .. } | MangleType::RvalueReference { to, .. } => {
                cur = env.fold_typedef(&to);
            },
            other => return other,
        }
    }
}

/// D374: 这枚操作数是不是**类类型** (引用层任意多)。
///
/// 只用来决定「要不要问运算符模板」: 两侧都不是类时内建运算成立, 不允许改写。
/// 枚举类型不算类 —— 它与类同用 [`MangleType::Class`] 这一变体, 但运算符候选
/// 口径不同 (见 [`TplEnv::enum_types`])。
fn ty_is_class_operand(env: &TplEnv, t: &MangleType) -> bool {
    match t {
        MangleType::Class(n) => !env.is_enum_type(n),
        // 模板特化 (含 typedef 折出来的那一种) 在类型层是类类型 —— `poly_uint16`
        // 写出时是 `Class("poly_uint16")`, 折开后是 `Template{poly_int, …}`。
        MangleType::Template { .. } => true,
        MangleType::Reference { to, .. } | MangleType::RvalueReference { to, .. } => {
            ty_is_class_operand(env, to)
        },
        _ => false,
    }
}

/// D374 [over.match.oper]/3.2: 左侧类自己声明了同名**成员**运算符时不改写 ——
/// 成员候选在 sema 的候选集里, 且优先于非成员候选; 抢在它前面会绑错函数。
fn class_has_member_op(env: &TplEnv, ty: &MangleType, code: &str) -> bool {
    let name = match ty {
        MangleType::Class(n) => n,
        // 书写形态的模板特化: 类作用域表里可能按模板名或实例名登记, 两处都查.
        MangleType::Template { name: tn, .. } => {
            let by_tpl = env.class_ops.get(tn).is_some_and(|ops| {
                ops.iter()
                    .any(|(op, _is_const, arity, _ret)| *op == code && *arity == 1)
            });
            return by_tpl;
        },
        MangleType::Reference { to, .. } | MangleType::RvalueReference { to, .. } => {
            return class_has_member_op(env, to, code)
        },
        _ => return false,
    };
    env.class_ops.get(name).is_some_and(|ops| {
        ops.iter()
            .any(|(op, _is_const, arity, _ret)| *op == code && *arity == 1)
    })
}

fn infer_expr_ty(e: &CppExpr, env: &TplEnv) -> Option<MangleType> {    match e {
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
        // D65/D66: 前缀决定所指类型 (`u""` → `char16_t*`), 不能一律按 `char`。
        e if crate::cpp::parser::string_lit_parts(e).is_some() => {
            let enc = crate::cpp::parser::string_lit_parts(e).unwrap().enc;
            Some(MangleType::ptr(Box::new(match enc {
                crate::cpp::const_text::StrEncoding::Narrow => MangleType::Char,
                crate::cpp::const_text::StrEncoding::Wide => MangleType::Wchar,
                crate::cpp::const_text::StrEncoding::Char16 => MangleType::Char16,
                crate::cpp::const_text::StrEncoding::Char32 => MangleType::Char32,
            })))
        },
        // D391: 声明作用域内的枚举量裸名同样要有类型 (限定写法见本函数下面的
        // `QualifiedAccess` 臂)。
        CppExpr::Ident(n) => env
            .lookup(n)
            .or_else(|| env.enum_consts.get(n.as_str()).and_then(|t| t.clone())),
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
        // D391: 枚举量作实参 (`n::f(4, n::A)`) —— 它的类型是所在枚举
        // (`Class(枚举名)`, 与形参表里的拼法一致)。限定写法先按全路径查, 再退裸名
        // (同名冲突已置 `None`, 此处自然推不出而不猜)。
        CppExpr::QualifiedAccess(path, n) => {
            let q = format!("{}::{}", path.join("::"), n);
            env.enum_consts
                .get(&q)
                .and_then(|t| t.clone())
                .or_else(|| env.enum_consts.get(n.as_str()).and_then(|t| t.clone()))
                .or_else(|| env.fn_ret.get(n.as_str()).cloned())
        },
        CppExpr::Ref(x) => {
            infer_expr_ty(x, env).map(|t| MangleType::lref_to_operand(t))
        },
        CppExpr::AddrOf(x) => {
            infer_expr_ty(x, env).map(|t| MangleType::ptr_to_operand(t))
        },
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
                let hit = class_scope_chain(env, None)
                    .iter()
                    .find_map(|c| env.class_mfns.get(c).and_then(|m| m.get(n.as_str())).cloned());
                // D619: 函数式构造 `S ()` / `S (x)` 的结果是那一枚类的临时量。
                hit.or_else(|| temporary_class_ty(env, n))
            }
            // M53: 成员调用 `h.get()` / `p->get()` 也是函数模板实参的常见形态.
            // 之前只当 None 回去, 使 `id(h.get())` 整个调用点不被实例化.
            // D259: 对象类型经 `member_object_ty` 归一 (引用层任意多, 再吃一层指针),
            // `vec<T> *&v` 的 `v->address ()` 以前在这里被判成「不是指针」而推不出。
            CppExpr::Member(obj, m) | CppExpr::PtrMember(obj, m) => {
                let bt = infer_expr_ty(obj, env)?;
                // D285: 同 `field_of` —— 对象的拼写可能是 typedef 名。
                let owner = class_owner_of(&member_object_ty(env.fold_typedef(&bt)), env)?;
                trace_owner_miss(env, &owner, m);
                env.class_mfns.get(&owner)?.get(m.as_str()).cloned()
            },
            CppExpr::QualifiedAccess(path, n) => {
                let spelled = format!("{}::{}", path.join("::"), n);
                env.fn_ret
                    .get(n.as_str())
                    .cloned()
                    // FIX: `symtab_node::get(decl)` —— 类静态成员限定调用的返回类型。
                    // class_mfns 按短类名建键, QualifiedAccess 的 path 里最后一段是类名
                    // (前面可能是命名空间), 所以从后往前找第一个能命中 class_mfns 的段。
                    .or_else(|| {
                        path.iter().rev().find_map(|cls| {
                            env.class_mfns.get(cls)?.get(n.as_str()).cloned()
                        })
                    })
                    // D619: 限定写出的函数式构造 `n::S ()` / `O::I ()`。
                    .or_else(|| temporary_class_ty(env, &spelled))
            },
            // D1059: 带显式模板实参的调用 `m<T>(...)` 与上面 `Ident(n)` 同一问句 ——
            // `auto x = m<T>(...)` 的 auto 推导走 `deduce_local_auto → infer_expr_ty`,
            // 此前本臂只认 Ident/Member/QualifiedAccess, TemplateIdent 落 `_ => None`
            // ⇒ `auto` 停在 Auto ⇒ 全局声明撞 `unsupported type: Auto` (GCC
            // `pp_token_list::push_back` 里的 `auto tok = make_token<Subclass>(...)`
            // 正是这条)。与 Ident 臂同一真源: 先全局 fn_ret, 再按类作用域链查
            // class_mfns (index_class 已把成员模板的返回类型登记进去)。函数式构造
            // `Tpl<...>(...)` 查不到就返回 None, 由 callee_written_type 那条既有路接手。
            CppExpr::TemplateIdent { name: n, args: targs } => {
                if let Some(t) = env.fn_ret.get(n) {
                    return Some(t.clone());
                }
                class_scope_chain(env, None)
                    .iter()
                    .find_map(|c| env.class_mfns.get(c).and_then(|m| m.get(n.as_str())).cloned())
                    .or_else(|| {
                        // `Tpl<A…>()` 是**类模板特化的临时量构造**, 它的类型要带实参表
                        // (`Template{name,args}`)。旧写法一律交 `temporary_class_ty` 的
                        // 裸 `Class(name)`, 把 `<A…>` 吞掉 —— 模板实参推导据此把
                        // `insertion_sort` 的 `Compare` 推成裸 `Class("ns::less_op")`,
                        // 实例函数形参落到 sema 报 `unknown class type: ns::less_op`
                        // (实测 GCC ruler.cc 的 `std::sort(first,last)` 首错)。
                        // 只有确认名字是类、且**带了显式实参**时才补这一层; 零实参
                        // 和非类名字沿用旧口径, 绝不猜。
                        let class_ty = temporary_class_ty(env, n);
                        if !targs.is_empty() && class_ty.is_some() {
                            Some(MangleType::Template {
                                name: n.clone(),
                                args: targs.clone(),
                            })
                        } else {
                            class_ty
                        }
                    })
            },
            _ => None,
        },
        CppExpr::UnaryOp(op, x) => match op {
            crate::cpp::parser::UnaryOpKind::Not | crate::cpp::parser::UnaryOpKind::LNot => {
                Some(MangleType::Bool)
            },
            crate::cpp::parser::UnaryOpKind::Deref => {
                // D1065: 指针可能是 typedef (`diagnostic_event_id_ptr`), 先折别名才看得到
                // Pointer 那一层 (`*event_id` 在 `format_phase_2` 里正撞这一形)。
                let t = env.fold_typedef(&infer_expr_ty(x, env)?);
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
        // D358: `alignof` 的结果类型同样是 `size_t` ([expr.alignof]/2)。
        CppExpr::Sizeof(_) | CppExpr::Alignof(_) => Some(MangleType::Ulong),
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
            // D311: 剥引用层与引用种类无关 ([expr.ref]/4 的 lhs 是 glvalue,
            // `Widget&& w` 的 `w.m` 与 `Widget& w` 同一条路)。
            MangleType::RvalueReference { to, .. } => t = *to,
            other => break other,
        }
    }
}

/// D466 仪器: 需求通道那些**静默出口**必须说得出「问的是哪一条表达式」。
/// 整棵 AST 打出来读不了，取前 160 个字符（按字符切，不按字节，防多字节 UTF-8 截断 panic）。
fn dbg_expr_head(e: &CppExpr) -> String {
    let s = format!("{e:?}");
    let cut = s.char_indices().nth(160).map(|(i, _)| i).unwrap_or(s.len());
    s[..cut].to_string()
}

/// D619: 一次**函数式构造**调用 (`S ()` / `n::S (x)` / `O::I ()`) 的结果类型 ——
/// 那一枚类的临时量 ([dcl.type.class]/... 书写名就是类型)。
///
/// 只在「这个名字确实是本 TU 登记过的类」时才答: `ns_types` 收命名空间类与嵌套类的
/// **完整拼写** (D376), `class_fields` 收短名键。不是类名的调用交回 `None`, 与缺这一臂
/// 时同一条如实硬错 —— 这里绝不把「叫得出名字的调用」都当构造 (那会把推不出类型的
/// 实参喂进候选选择, 是猜)。
///
/// 交回的是**书写形态**而不是还原后的链: 成员模板的登记键同样按书写链建
/// (`collect_templates_from_decl` 的 `join_prefix`), 两侧同一口径。
fn temporary_class_ty(env: &TplEnv, spelled: &str) -> Option<MangleType> {
    if spelled.contains("::") {
        return env
            .ns_types
            .contains(spelled)
            .then(|| MangleType::Class(spelled.to_string()));
    }
    env.class_fields
        .contains_key(spelled)
        .then(|| MangleType::Class(spelled.to_string()))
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
        //
        // D1077: **普通对象**的名字 (局部 / 形参 / 数据成员) 也要能答: 它的 cv 就是
        // 声明上的 cv ([dcl.type.cv]/1), 而判据在 [`TplEnv::object_const`]。
        //
        // 缺这一格的后果不是「答不出」而是「整条链断掉」: `std::vector<T>` 的
        // `operator[]` 有 const / 非 const 两版 ([over.match.oper]/3.2), 返回类型
        // 不同 (`T&` vs `const T&`); 对象的 cv 判不出时 [`member_operator_ret`]
        // 按「候选全等才答」弃答 ⇒ 类类型的下标推不出元素类型 ⇒ 模板实参推导
        // 静默跳过 ⇒ 调用点原样留给 sema ⇒ `'max' not found in qualified name`
        // (实测 GCC `gcc/text-art/table.h:65`:
        // `m_requirements[idx] = std::max (m_requirements[idx], amount);` ——
        // `m_requirements` 是 `std::vector<int>` 数据成员, `std::max` 来自
        // `<bits/stl_algobase.h>` 的两参模板)。
        CppExpr::Ident(n) => match env.lookup(n)? {
            t @ (MangleType::Reference { .. } | MangleType::RvalueReference { .. }) => {
                referent_is_const(&t)
            },
            // 普通对象: cv 问 [`TplEnv::object_const`] (局部 / 形参 / 数据成员)。
            _ => env.object_const(n),
        },
        _ => None,
    }
}

/// 一个**指针/引用类型**的所指是否 `const` (非指针/引用 = 看不出来)。`volatile` 一律
/// `None` —— 本层的成员运算符候选只有 const 一位可判 (见 [`object_is_const`])。
fn referent_is_const(t: &MangleType) -> Option<bool> {
    let cv = match t {
        // D311: 右值引用的所指 cv 与左值引用同义 (限定的是被引用的那个对象)。
        MangleType::Pointer { to_cv, .. }
        | MangleType::Reference { to_cv, .. }
        | MangleType::RvalueReference { to_cv, .. } => *to_cv,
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
    let owner = class_owner_of(bt, env)?;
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
        MangleType::Pointer { .. }
        | MangleType::Reference { .. }
        // D311: 别名目标可能是 `T&&` (`typedef Widget&& rw_t;`) —— 与 `T&` 同一处理。
        | MangleType::RvalueReference { .. } if &folded != bt =>
        {
            member_object_ty(folded)
        },
        other => other,
    };
    let owner = match class_owner_of(bt, env) {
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
    // D1105: `class_fields` 按 `ClassDecl.name` (短名) 建键, 而 range-for 元素类型
    // 从 typedef 折出的类键可能带完整限定前缀 (`text_art::table::cell_placement`)。
    // 与 `TplEnv::lookup` 的 D1067 同一口径: 仅在限定键没命中时退回短名, 不引入
    // 新的身份判定, 也不改 D268「同短名不同命名空间仍是两个实体」的全局规则。
    if found.is_none() {
        for c in &chain {
            let short = c.rsplit("::").next().unwrap_or(c.as_str());
            if short == c {
                continue;
            }
            if let Some(f) = env.class_fields.get(short).and_then(|m| m.get(field)) {
                found = Some(f.clone());
                break;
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
/// D616: 收集器产出的**一条**模板引用请求。
///
/// `links` 是链式静态访问 (`A<..>::B<..>::member`) 的中间限定链接; 空 = 旧的
/// 「头段 + 一枚末段」形态 (逐字保持)。链尾必须随请求一起走, 因为**头段实例的
/// 名字只有在头段建成之后才知道** —— 收集期无法把它折成 `{实例}::B<..>` 的名字。
struct RefItem {
    name: String,
    args: Vec<MangleType>,
    links: Vec<TplSegment>,
    point: InstPoint,
    /// 来自 `Need::Deferred` 位置上「嵌套 template-id 实参」的补发请求 (见
    /// `collect_template_refs_from_type`)。结算处据此拒绝过早实例化带基类的模板。
    deferred_nested: bool,
}

impl RefItem {
    fn new(name: &str, args: &[MangleType], point: InstPoint) -> Self {
        Self {
            name: name.to_string(),
            args: args.to_vec(),
            links: Vec::new(),
            point,
            deferred_nested: false,
        }
    }
}

struct RefSink {
    /// 当前使用点 (top 由触发它的顶层声明给定, ns 随下降逐段延长)
    point: InstPoint,
    /// D195: 顶层 / 命名空间级 typedef·using 别名 → 目标类型 (共享, 每 TU 建一次)。
    ///
    /// 别名只是**另一个名字**, 完整性要求穿透到目标: `T v;` 要求 `T` 的目标
    /// 完整。D195 把别名行的实例化推迟之后, 若不顺着别名再走一遍, 被推迟的
    /// 实例化就永远等不到它真正的完整性使用点 (`wide_int` 全是这么用的)。
    aliases: std::rc::Rc<std::collections::HashMap<String, MangleType>>,
    /// D1099 [dcl.typedef]/1 + [basic.lookup.qual]/1: **成员别名**表 (键 =
    /// `Owner::member` 的限定形态), 供引用走查器穿透「限定写的成员别名」。
    ///
    /// 真源是 [`TemplateRegistry::member_typedefs`] (D235 立的成员别名唯一真源;
    /// 键 = 完整限定形态 + 短形态两份, 与 `plain_classes` 同规)。共享一份, 每个
    /// 队列项的 `RefSink` 只 `clone` 一个 `Rc` —— 与上面的 `aliases` 同一姿态。
    member_aliases: std::rc::Rc<std::collections::HashMap<String, MangleType>>,
    /// D195: 别名链展开深度, 防自指别名 (`typedef A B;` 且 B 的目标又含 A) 递归。
    alias_depth: usize,
    /// 是否在命名空间**链**上 (一旦穿过类体 / `extern "C"` 块 / `export` 块,
    /// 链就不再描述可容纳独立类定义的词法层 —— 清空, 实例退回顶层落位)
    items: Vec<RefItem>,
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
    /// [basic.scope.block] 块作用域 `typedef` 别名: 名字 → 目标类型, 与
    /// [`Self::vars`] 同进同出。
    ///
    /// 引用实参 (`poly_int<N, C>` 里那个 `C`) 在计算身份前必须按别名穿透 ——
    /// C++ 的 `poly_int<N, C>` 里 `C` 若是同一层体里刚声明的 `typedef ... C;`,
    /// 它就是别名而非形参。不穿透会请求一枚**从未存在于任何作用域**的实例
    /// (`poly_int<1, C>`), 下游按字面名 `C` 去解析字段类型, 报
    /// `unknown class type: C`。`gcc/poly-int.h` 的 `operator*` 体正是这一形:
    /// `typedef POLY_CONST_COEFF (Ca, Cb) C; poly_int<N, C> r;`。
    local_aliases: Vec<HashMap<String, MangleType>>,
    /// D317: **本 sink 只用于预折 `decltype` 实参** —— 不产出任何实例化引用。
    ///
    /// 置位时 [`Self::push_ref`] 与 `collect_template_refs_from_type` 改成「把实参/类型
    /// 树里每个 decltype 节点按当前作用域折好记在节点上, 然后返回」, 其余走查照旧
    /// (词法作用域栈与 [`Self::vars`] 的进出规则**逐字复用**收集器那一条, 绝不另写一份
    /// 作用域模型 —— 两份作用域模型正是本仓反复踩到的漂移来源)。
    resolve_decltype_only: bool,
    ambiguous_globals: HashSet<String>,
    /// D317: 本 TU 全部模板形参名。折出的类型若提到其中任何一个, 它就是**依赖名**
    /// ([temp.dep.type]) —— 还没代入实参, 不代表任何类型, 不许记进节点。
    formal_names: Vec<String>,
    /// D360: 与 [`Self::vars`] 同一类补丁, 但服务的是**调用结果**上的成员访问。
    ///
    /// `hash_table_usage ().register_descriptor (…)` (`gcc/hash-table.h:667` 起那一族)
    /// 的完整性使用点在「被调对象的类型」上, 而那个类型只写在**函数声明的返回类型**里 ——
    /// 表达式树上没有类型, 收集器按 D199 的办法只查得到「名字」那一类 (`x.len`)。
    /// 于是名字查不到就什么都不做的既有口径, 对 `f().m` 这一形就成了
    /// `invalid use of incomplete type '__dcc_template_…'` 的榜首 (generator 9 枚)。
    /// 表按 `name -> 各重载的返回类型` 存, **只有唯一解时**才用 (见 [`Self::lookup_fn_ret`]),
    /// 与 `ambiguous_globals` 同一条「歧义不许猜」判据。
    /// 表挂在 resolver 上、由所有 sink 共享一份 (`Rc<RefCell<..>>`): 返回类型与使用点
    /// 分属**不同的工作表项** (`usage` 的声明 vs `probe` 的体), 实例成员体还要晚一轮。
    fn_rets: std::rc::Rc<std::cell::RefCell<HashMap<String, Vec<MangleType>>>>,
    /// D317: 预折趟的函数签名表 (只为 `decltype` / `auto` 的调用类型推断服务)。
    /// 正常收集趟恒为 `None`。
    fn_sigs: Option<HashMap<String, Vec<DecltypeFnSig>>>,
}

impl RefSink {
    fn push_ref(&mut self, name: &str, args: &[MangleType]) {
        self.push_ref_with_links(name, args, &[]);
    }

    /// D616: 链式静态访问 `name<args>::l1<..>::…::member` 的引用请求。
    /// 头段与链尾作为**同一条**工作表项提交, 驱动先建头段实例, 再按链接逐段
    /// 建成员类模板实例 (名字只有那时才知道)。
    fn push_chain_ref(&mut self, name: &str, args: &[MangleType], links: &[TplSegment]) {
        if links.is_empty() {
            self.push_ref(name, args);
            return;
        }
        self.push_ref_with_links(name, args, links);
    }

    fn push_ref_with_links(&mut self, name: &str, args: &[MangleType], links: &[TplSegment]) {
        // D317: 预折这一趟不产出引用。实参表是「一个模板特化的身份输入」, 所以折叠
        // 必须**在进入身份计算之前**发生在这里 —— 这里是收集器手上还有词法作用域的
        // 最后一个位置 (注册表那条路上只剩摊平的实参表, 谁的声明在场都问不出来)。
        if self.resolve_decltype_only {
            for a in args {
                self.record_decltype_arg(a, 0);
            }
            // D616: 链尾每一段的实参表同样参与身份 (`A<..>::B<N>` 的 N)。
            for l in links {
                for a in &l.args {
                    self.record_decltype_arg(a, 0);
                }
            }
            return;
        }
        // [basic.scope.block]: 实参里写的名字可能是**本层体里刚声明的 typedef**
        // (`poly_int<N, C>` + `typedef POLY_CONST_COEFF (Ca, Cb) C;`). 别名不是
        // 类型身份的一部分, 必须先折成目标类型再算 key / 建实例, 否则请求的是一枚
        // 拼写上有、语义上不存在的特化。展开只沿词法作用域里**已声明**的别名走,
        // 与任何求值/猜测无关。
        let expanded: Vec<MangleType> = args
            .iter()
            .map(|a| self.expand_local_aliases(a))
            .collect();
        let args = expanded.as_slice();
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
        self.items.push(RefItem {
            name: name.to_string(),
            args: args.to_vec(),
            links: links.to_vec(),
            point: self.point.clone(),
            deferred_nested: false,
        });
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

    /// [basic.scope.block]: 记下本层引入的别名; 与 [`Self::declare_var`] 同一个
    /// 作用域层, 因此内层声明天然遮蔽外层, 出块即失效。
    fn declare_local_alias(&mut self, name: &str, target: &MangleType) {
        if !name.is_empty() {
            if let Some(top) = self.local_aliases.last_mut() {
                top.insert(name.to_string(), target.clone());
            }
        }
    }

    fn lookup_local_alias(&self, name: &str) -> Option<MangleType> {
        self.local_aliases
            .iter()
            .rev()
            .find_map(|s| s.get(name).cloned())
    }

    /// 把类型里出现的块作用域别名折成目标类型 (含嵌套位置)。
    ///
    /// 复用 [`crate::cpp::template::substitute_type`] 作为唯一的「名字→类型」代入
    /// 实现: 它已经覆盖 Template/TplMember/Pointer/Array/NtExpr 等全部复合形态,
    /// 这里只负责按词法作用域把别名表摊成参数表, 并迭代到不动点 (别名链
    /// `typedef A B; typedef B C;`)。深度上限只防自指别名。
    fn expand_local_aliases(&self, ty: &MangleType) -> MangleType {
        if self.local_aliases.iter().all(|s| s.is_empty()) {
            return ty.clone();
        }
        let mut names: Vec<String> = Vec::new();
        let mut targets: Vec<MangleType> = Vec::new();
        // 逆序 = 内层优先; 同名的外层声明不再进入参数表 ([basic.scope.hiding])。
        for scope in self.local_aliases.iter().rev() {
            for (n, t) in scope {
                if !names.iter().any(|x| x == n) {
                    names.push(n.clone());
                    targets.push(t.clone());
                }
            }
        }
        let mut cur = ty.clone();
        for _ in 0..8 {
            let next = crate::cpp::template::substitute_type(&cur, &names, &targets);
            if next == cur {
                break;
            }
            cur = next;
        }
        cur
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
        // 块作用域别名同链 (见 [`Self::declare_local_alias`])。
        self.local_aliases.push(HashMap::new());
    }

    fn pop_var_scope(&mut self) {
        self.vars.pop();
        self.local_ty_scopes.pop();
        self.local_aliases.pop();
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

    /// D360: 登记一枚函数的**返回类型** (收集器走到它的声明时)。预折那一趟不写。
    fn declare_fn_ret(&mut self, name: &str, ret: &MangleType) {
        if name.is_empty() || self.resolve_decltype_only {
            return;
        }
        let mut table = self.fn_rets.borrow_mut();
        let slot = table.entry(name.to_string()).or_default();
        if !slot.iter().any(|t| t == ret) {
            slot.push(ret.clone());
        }
    }

    /// `f().m` / `f()->m` 里被调那个函数的名字; 只认裸名调用与 `T(args)` 函数式
    /// 记法之外的**普通调用** (`Call(Ident(n), ..)`)。限定名 / 模板调用 / 成员对象
    /// 一律 `None` —— 那是把猜测引进来, 不是补判据。
    fn called_fn_name(obj: &CppExpr) -> Option<String> {
        match obj {
            CppExpr::Call(callee, _) => match &**callee {
                CppExpr::Ident(n) => Some(n.clone()),
                _ => None,
            },
            _ => None,
        }
    }

    /// [expr.ref]/4 的实际形态: `.` 剥尽引用层, `->` 剥尽引用层后再剥一层指针。
    /// 判据与 `Ident` 那一支共用同一份实现 (D254 立的), 不许出现第二份抄本。
    fn member_access_object_type(e: &CppExpr, declared: &MangleType) -> MangleType {
        let peel_refs = |mut t: MangleType| -> MangleType {
            loop {
                match t {
                    MangleType::Reference { to, .. } => t = *to,
                    // D311: 剥引用层与引用种类无关 ([expr.ref]/4 的 lhs 是 glvalue)。
                    MangleType::RvalueReference { to, .. } => t = *to,
                    other => break other,
                }
            }
        };
        let base = peel_refs(declared.clone());
        match e {
            CppExpr::PtrMember(..) => match base {
                MangleType::Pointer { to, .. } => *to,
                _ => declared.clone(),
            },
            _ => base,
        }
    }

    /// D360: 查返回类型。**同名多枚不同类型 ⇒ 一律不猜** (返回 `None`)。
    ///
    /// 猜错的代价是「把一个并不要求完整的特化塞进工作表」—— 那正是 D195 立誓不许的
    /// 过度实例化, 也是本仓反复出现的静默错值来源。少一个候选只是回到今天这条硬错。
    fn lookup_fn_ret(&self, name: &str) -> Option<MangleType> {
        let table = self.fn_rets.borrow();
        match table.get(name) {
            Some(v) if v.len() == 1 => Some(v[0].clone()),
            _ => None,
        }
    }

    /// D317: 顶层 (含命名空间) 声明的变量名记进**最外层**作用域, 供预折 `decltype` 用。
    ///
    /// 只在 `resolve_decltype_only` 那一趟里调用: 正常收集趟不往里写, 于是
    /// `lookup_var` 既有判据 (成员访问的完整性使用点) 一个都不变。
    /// 同名**不同类型** → 整名拉黑 (见 [`Self::ambiguous_globals`]), 歧义不许猜。
    fn declare_global_for_decltype(&mut self, name: &str, ty: &MangleType) {
        if name.is_empty() || self.ambiguous_globals.contains(name) {
            return;
        }
        let bottom = match self.vars.first_mut() {
            Some(b) => b,
            None => return,
        };
        match bottom.get(name) {
            Some(prev)
                if crate::cpp::template::type_key(prev) != crate::cpp::template::type_key(ty) =>
            {
                bottom.remove(name);
                self.ambiguous_globals.insert(name.to_string());
            },
            Some(_) => {},
            None => {
                bottom.insert(name.to_string(), ty.clone());
            },
        }
    }

    /// D317: 按**当前作用域**查 `decltype` 操作数所命名的那个实体的声明类型。
    ///
    /// 只认 [expr.decltype]/3 的 id-expression 一形 (裸名), 且:
    /// - 裸名沿 [`Self::lookup_var`] 的作用域栈由内向外查 (形参 / 局部 / 包围类成员 /
    ///   顶层变量), 命中最内层那一个就是它 ([basic.scope.hiding]), 无歧义可言;
    /// - 命中在**最外层** (全局层) 而该名字被拉黑 → `None`;
    /// - 折出的类型提到任何模板形参名 → `None` ([temp.dep.type]: 依赖名不代表类型);
    /// - `auto` / `decltype(auto)` → `None` (它**不是**那个类型, 由初值推出来的才是;
    ///   记成 `auto` 会让两个不同初值的 `decltype(a)` 塌成同一个键 —— 静默错值)。
    ///
    /// 其余一切操作数形态 (成员访问、调用、任何要重载决议 / 值类别的写法) 一律
    /// `None`: 本站不猜, 也猜不对。未折的节点保持 `DecltypeOf`, 身份判定的两侧都按
    /// 同一份未折形态比 —— 于是「不匹配」而不是「两枚实体」。
    fn lookup_decltype_operand(&self, name: &str) -> Option<MangleType> {
        self.lookup_named_type(name, &HashMap::new())
    }

    /// D317: 在**当前词法作用域** (再叠一层 `overlay`, 用于被调函数体里把形参名换成
    /// 调用点推出的类型) 里查一个名字的声明类型。判据与 [`Self::lookup_decltype_operand`]
    /// 逐字同源 —— 两处只能有一份「哪些类型不许参与折叠」的规则。
    fn lookup_named_type(
        &self,
        name: &str,
        overlay: &HashMap<String, MangleType>,
    ) -> Option<MangleType> {
        if name.is_empty() || name.contains("::") {
            return None;
        }
        if let Some(ty) = overlay.get(name) {
            return self.check_ty_for_folding(ty);
        }
        for (depth, layer) in self.vars.iter().enumerate().rev() {
            if let Some(ty) = layer.get(name) {
                if depth == 0 && self.ambiguous_globals.contains(name) {
                    return None;
                }
                return self.check_ty_for_folding(ty);
            }
        }
        None
    }

    /// D317: 可以参与折叠的类型必须**已经是一个真实类型** —— `auto` 叶子代表
    /// 「还没推出来」, 依赖名代表「还没代入」, 两者记进节点都会把不同的东西塌成
    /// 同一个键。
    fn check_ty_for_folding(&self, ty: &MangleType) -> Option<MangleType> {
        if matches!(ty, MangleType::Auto | MangleType::DecltypeAuto) {
            return None;
        }
        if crate::cpp::template::type_mentions_name(ty, &self.formal_names) {
            return None;
        }
        Some(ty.clone())
    }

    /// D317: 折一个延迟 `decltype` 节点 —— 已有答案就用答案, 否则按
    /// [expr.decltype]/3-6 在 `overlay` 作用域里给出操作数表示的类型。
    fn decltype_of_deferred(
        &self,
        d: &crate::cpp::mangle::DeferredDecltype,
        overlay: &HashMap<String, MangleType>,
        depth: u32,
    ) -> Option<MangleType> {
        if let Some(t) = d.denoted() {
            return Some(t);
        }
        if depth >= 16 {
            return None;
        }
        self.decltype_of_expr(&d.expr, overlay, depth + 1)
    }

    /// [expr.decltype]/3-6: 操作数所表示的类型。
    ///
    /// 裸 id-expression 走**声明类型**这一条 (所以 `int x` 的 `decltype(x)` 是
    /// `int` 而不是 `int&`); 其余表达式按值类别包装 ([expr.decltype]/4: 左值 →
    /// `T&`, 将亡值 → `T&&`, 纯右值 → `T`)。
    fn decltype_of_expr(
        &self,
        e: &CppExpr,
        overlay: &HashMap<String, MangleType>,
        depth: u32,
    ) -> Option<MangleType> {
        if let CppExpr::Ident(n) = e {
            return self.lookup_named_type(n, overlay);
        }
        let t = self.expr_ty(e, overlay, depth + 1)?;
        Some(match t.cat {
            ValCat::Lvalue => MangleType::lref(Box::new(t.ty)),
            ValCat::Xvalue => MangleType::rref(Box::new(t.ty)),
            ValCat::Prvalue => t.ty,
        })
    }

    /// D317: 预折趟的表达式类型推断。只覆盖**类型能由声明直接读出来**的形态;
    /// 推不出的 (`sizeof` 值、成员访问、重载决议、字符串字面量…) 一律 `None`,
    /// 于是外层保持未折 —— 诚实的不匹配, 不是猜。
    fn expr_ty(
        &self,
        e: &CppExpr,
        overlay: &HashMap<String, MangleType>,
        depth: u32,
    ) -> Option<Typed> {
        if depth >= 12 {
            return None;
        }
        match e {
            CppExpr::IntLit(v) => Some(Typed::prvalue(if *v > i32::MAX as i64 || *v < i32::MIN as i64 {
                MangleType::Long
            } else {
                MangleType::Int
            })),
            CppExpr::NullPtr => Some(Typed::prvalue(MangleType::NullPtr)),
            CppExpr::FloatLit(text) => {
                let lt = text.to_ascii_lowercase();
                Some(Typed::prvalue(if lt.ends_with('f') {
                    MangleType::Float
                } else if lt.ends_with('l') {
                    MangleType::LongDouble
                } else {
                    MangleType::Double
                }))
            },
            CppExpr::Ident(n) => {
                let ty = self.lookup_named_type(n, overlay)?;
                let cat = match ty {
                    MangleType::RvalueReference { .. } => ValCat::Xvalue,
                    _ => ValCat::Lvalue,
                };
                Some(Typed { ty, cat })
            },
            CppExpr::BinOp(kind, l, r) => self.binop_ty(*kind, l, r, overlay, depth + 1),
            CppExpr::UnaryOp(kind, x) => match kind {
                UnaryOpKind::Neg | UnaryOpKind::Plus | UnaryOpKind::Not => {
                    let t = self.value_ty(x, overlay, depth + 1)?;
                    Some(Typed::prvalue(promote_int(t)))
                },
                UnaryOpKind::LNot => Some(Typed::prvalue(MangleType::Bool)),
                UnaryOpKind::Deref => {
                    let t = self.expr_ty(x, overlay, depth + 1)?;
                    let base = peel_refs_for_fold(t.ty);
                    match base {
                        MangleType::Pointer { to, .. } => Some(Typed {
                            ty: *to,
                            cat: ValCat::Lvalue,
                        }),
                        _ => None,
                    }
                },
                _ => None,
            },
            CppExpr::Ref(x) | CppExpr::AddrOf(x) => {
                let t = self.expr_ty(x, overlay, depth + 1)?;
                let base = peel_refs_for_fold(t.ty);
                Some(Typed::prvalue(MangleType::ptr_to_operand(base)))
            },
            CppExpr::Cast(ty, _) | CppExpr::StaticCast { ty, .. } => {
                Some(Typed::of_type(ty.clone()))
            },
            CppExpr::TypeTrait { .. } => Some(Typed::prvalue(MangleType::Bool)),
            CppExpr::Ternary { then, els, .. } => {
                let a = self.expr_ty(then, overlay, depth + 1)?;
                let b = self.expr_ty(els, overlay, depth + 1)?;
                if a.cat == b.cat && crate::cpp::template::type_key(&a.ty)
                    == crate::cpp::template::type_key(&b.ty)
                {
                    return Some(a);
                }
                // 两支不同: 只有算术类型有确定的公共类型 ([expr.cond]/5); 其余不猜。
                let av = self.value_ty_of(a);
                let bv = self.value_ty_of(b);
                usual_arith(&av, &bv).map(Typed::prvalue)
            },
            CppExpr::Call(callee, args) => {
                let name = match &**callee {
                    CppExpr::Ident(n) => n.clone(),
                    _ => return None,
                };
                self.call_ret_ty(&name, args, overlay, depth + 1)
            },
            _ => None,
        }
    }

    /// [conv.lval]: 从表达式取**值**时的类型 —— 剥引用层、剥顶层 cv;
    /// 数组/函数再按 [conv.array] / [conv.func] 退化。
    fn value_ty(
        &self,
        e: &CppExpr,
        overlay: &HashMap<String, MangleType>,
        depth: u32,
    ) -> Option<MangleType> {
        let t = self.expr_ty(e, overlay, depth + 1)?;
        Some(self.value_ty_of(t))
    }

    fn value_ty_of(&self, t: Typed) -> MangleType {
        let ty = peel_refs_for_fold(t.ty);
        let ty = ty.strip_fn_param_top_cv().clone();
        match ty {
            MangleType::Array(inner, _) | MangleType::ArrayDyn(inner, _) => {
                MangleType::ptr(inner)
            },
            MangleType::Function { .. } => MangleType::ptr(Box::new(ty)),
            other => other,
        }
    }

    /// [dcl.spec.auto]/6-7: `auto` 从初值推导时的退化 —— 与 [`Self::value_ty_of`]
    /// 同一份规则 (引用/顶层 cv 去掉, 数组/函数退化成指针)。
    fn decay_for_auto(&self, t: Typed) -> MangleType {
        self.value_ty_of(t)
    }

    /// `auto x = init;` / `decltype(auto) x = init;` 的推导。
    /// 只认 `auto` / `decltype(auto)` 叶子; 其余 (引用形 `auto&`) 不猜。
    fn deduce_auto_type(&self, declared: &MangleType, init: &CppExpr) -> Option<MangleType> {
        match declared {
            MangleType::Auto => {
                let t = self.expr_ty(init, &HashMap::new(), 0)?;
                Some(self.decay_for_auto(t))
            },
            MangleType::DecltypeAuto => self.decltype_of_expr(init, &HashMap::new(), 0),
            MangleType::Qualified { cv, to }
                if matches!(**to, MangleType::Auto | MangleType::DecltypeAuto) =>
            {
                let inner = self.deduce_auto_type(to, init)?;
                Some(MangleType::qualified(*cv, Box::new(inner)))
            },
            _ => None,
        }
    }

    /// 二元表达式的类型 ([expr.arith.conv] / [expr.ass] / [expr.sub] / [expr.ref])。
    fn binop_ty(
        &self,
        kind: BinOpKind,
        l: &CppExpr,
        r: &CppExpr,
        overlay: &HashMap<String, MangleType>,
        depth: u32,
    ) -> Option<Typed> {
        use BinOpKind::*;
        match kind {
            EqEq | Lt | Gt | Le | Ge | Ne | LAnd | LOr => {
                Some(Typed::prvalue(MangleType::Bool))
            },
            // [expr.ass]/1: 赋值的结果是**左值**, 类型 = 左操作数 (未剥 cv 的) 类型。
            Assign | AddAssign | SubAssign | MulAssign | DivAssign | ModAssign
            | ShlAssign | ShrAssign | AndAssign | OrAssign | XorAssign => {
                self.expr_ty(l, overlay, depth + 1)
            },
            Index => {
                let bt = self.expr_ty(l, overlay, depth + 1)?;
                let base = peel_refs_for_fold(bt.ty);
                match base {
                    MangleType::Array(inner, _) => Some(Typed {
                        ty: *inner,
                        cat: if bt.cat == ValCat::Prvalue {
                            ValCat::Xvalue
                        } else {
                            ValCat::Lvalue
                        },
                    }),
                    MangleType::Pointer { to, .. } => Some(Typed {
                        ty: *to,
                        cat: ValCat::Lvalue,
                    }),
                    _ => None,
                }
            },
            // 指针算术 ([expr.add]): 结果仍是指针; 两个指针相减是 ptrdiff_t (long)。
            Add | Sub => {
                let lt = self.value_ty(l, overlay, depth + 1)?;
                let rt = self.value_ty(r, overlay, depth + 1)?;
                let lp = matches!(lt, MangleType::Pointer { .. } | MangleType::Array(..));
                let rp = matches!(rt, MangleType::Pointer { .. } | MangleType::Array(..));
                if lp && rp {
                    return if matches!(kind, Sub) {
                        Some(Typed::prvalue(MangleType::Long))
                    } else {
                        None
                    };
                }
                if lp {
                    return Some(Typed::prvalue(lt));
                }
                if rp {
                    return Some(Typed::prvalue(rt));
                }
                usual_arith(&lt, &rt).map(Typed::prvalue)
            },
            _ => {
                let lt = self.value_ty(l, overlay, depth + 1)?;
                let rt = self.value_ty(r, overlay, depth + 1)?;
                usual_arith(&lt, &rt).map(Typed::prvalue)
            },
        }
    }

    /// [over.call]: 对一个**裸名**可调用实体求调用结果的类型。
    ///
    /// 只处理「形参个数一致」的候选; 存在多枚时按实参类型与代入后形参类型的
    /// **逐字一致**数打分, 唯一最高分才认 (与 [`Self::lookup_fn_ret`] 的
    /// 「有歧义不许猜」同一判据)。
    fn call_ret_ty(
        &self,
        name: &str,
        args: &[CppExpr],
        outer: &HashMap<String, MangleType>,
        depth: u32,
    ) -> Option<Typed> {
        if depth >= 12 {
            return None;
        }
        let dbg = std::env::var_os("DCC_D317_DEBUG").is_some();
        let sigs = match self.fn_sigs.as_ref().and_then(|m| m.get(name)) {
            Some(s) => s,
            None => {
                if dbg {
                    eprintln!("[d317] call {}: no sig (table={})", name, self.fn_sigs.as_ref().map(|m| m.len()).unwrap_or(0));
                }
                return None;
            },
        };
        let mut arg_tys = Vec::with_capacity(args.len());
        for a in args {
            match self.value_ty(a, outer, depth + 1) {
                Some(t) => arg_tys.push(t),
                None => {
                    if dbg {
                        eprintln!("[d317] call {}: arg type unknown: {:?}", name, a);
                    }
                    return None;
                },
            }
        }
        if dbg {
            eprintln!(
                "[d317] call {} sigs={} args={:?}",
                name,
                sigs.len(),
                arg_tys.iter().map(crate::cpp::template::type_key).collect::<Vec<_>>()
            );
        }
        let mut best: Option<(usize, &DecltypeFnSig, HashMap<String, MangleType>)> = None;
        let mut tie = false;
        for sig in sigs {
            if sig.params.len() != arg_tys.len()
                || sig.params.iter().any(|(_, t)| matches!(t, MangleType::Ellipsis))
            {
                if dbg {
                    eprintln!(
                        "[d317]   cand skip arity: {} != {}",
                        sig.params.len(),
                        arg_tys.len()
                    );
                }
                continue;
            }
            let bindings = if sig.tpl_params.is_empty() {
                HashMap::new()
            } else {
                let mut raw = Vec::new();
                for ((_, pt), at) in sig.params.iter().zip(arg_tys.iter()) {
                    crate::cpp::template::collect_bindings(pt, at, &sig.tpl_params, &mut raw);
                }
                let mut m: HashMap<String, MangleType> = HashMap::new();
                let mut ok = true;
                for (n, t) in raw {
                    match m.get(&n) {
                        Some(prev)
                            if crate::cpp::template::type_key(prev)
                                != crate::cpp::template::type_key(&t) =>
                        {
                            ok = false;
                            break;
                        },
                        _ => {
                            m.insert(n, t);
                        },
                    }
                }
                if !ok || sig.tpl_params.iter().any(|p| !m.contains_key(p)) {
                    if dbg {
                        eprintln!(
                            "[d317]   cand skip bind: ok={} m={:?}",
                            ok,
                            m.keys().collect::<Vec<_>>()
                        );
                    }
                    continue;
                }
                m
            };
            let names: Vec<String> = bindings.keys().cloned().collect();
            let vals: Vec<MangleType> = names.iter().map(|n| bindings[n].clone()).collect();
            let sub_params: Vec<MangleType> = sig
                .params
                .iter()
                .map(|(_, t)| crate::cpp::template::substitute_type(t, &names, &vals))
                .collect();
            // 代入后仍依赖模板形参 = 这次调用没给出足够信息, 不许当答案。
            if sub_params
                .iter()
                .any(|t| crate::cpp::template::type_mentions_name(t, &sig.tpl_params))
            {
                continue;
            }
            let score = sub_params
                .iter()
                .zip(arg_tys.iter())
                .filter(|(pt, at)| {
                    crate::cpp::template::type_key(pt.strip_fn_param_top_cv())
                        == crate::cpp::template::type_key(at)
                })
                .count();
            match &best {
                Some((bs, _, _)) if *bs > score => {},
                Some((bs, _, _)) if *bs == score => tie = true,
                _ => {
                    best = Some((score, sig, bindings));
                    tie = false;
                },
            }
        }
        if tie {
            return None;
        }
        let (_, sig, bindings) = match best {
            Some(b) => b,
            None => {
                if dbg {
                    eprintln!("[d317] call {}: no viable candidate (tie={})", name, tie);
                }
                return None;
            },
        };
        let names: Vec<String> = bindings.keys().cloned().collect();
        let vals: Vec<MangleType> = names.iter().map(|n| bindings[n].clone()).collect();
        let scope: HashMap<String, MangleType> = sig
            .params
            .iter()
            .map(|(n, t)| (n.clone(), crate::cpp::template::substitute_type(t, &names, &vals)))
            .collect();
        let ret = if let Some(tr) = &sig.trailing {
            let tr = crate::cpp::template::substitute_type(tr, &names, &vals);
            match self.fold_decltype_return(&tr, &scope, depth + 1) {
                Some(t) => t,
                None => {
                    if dbg {
                        eprintln!("[d317] call {}: trailing unfold", name);
                    }
                    return None;
                },
            }
        } else {
            match &sig.ret {
                MangleType::Auto => self.deduce_auto_return(sig, &scope, false, depth + 1)?,
                MangleType::DecltypeAuto => {
                    self.deduce_auto_return(sig, &scope, true, depth + 1)?
                },
                MangleType::DecltypeOf(d) => self.decltype_of_deferred(d, &scope, depth + 1)?,
                other => crate::cpp::template::substitute_type(other, &names, &vals),
            }
        };
        if dbg {
            eprintln!("[d317] call {} -> {}", name, crate::cpp::template::type_key(&ret));
        }
        Some(match ret {
            MangleType::Reference { to, .. } => Typed {
                ty: *to,
                cat: ValCat::Lvalue,
            },
            MangleType::RvalueReference { to, .. } => Typed {
                ty: *to,
                cat: ValCat::Xvalue,
            },
            other => Typed::prvalue(other),
        })
    }

    /// 尾置返回类型可能自己是一个 `decltype(...)` (`auto add(..) -> decltype(a1+a2)`):
    /// 代入实参后按同一套规则折。
    fn fold_decltype_return(
        &self,
        ty: &MangleType,
        scope: &HashMap<String, MangleType>,
        depth: u32,
    ) -> Option<MangleType> {
        match ty {
            MangleType::DecltypeOf(d) => self.decltype_of_deferred(d, scope, depth + 1),
            other => Some(other.clone()),
        }
    }

    /// [dcl.spec.auto]/8: `auto` / `decltype(auto)` 返回类型由体里的 return 操作数推出。
    /// 多条 return 必须给出同一个答案; 有一条推不出就整体放弃 (不猜)。
    fn deduce_auto_return(
        &self,
        sig: &DecltypeFnSig,
        scope: &HashMap<String, MangleType>,
        keep_refs: bool,
        depth: u32,
    ) -> Option<MangleType> {
        if sig.returns.is_empty() {
            return None;
        }
        let mut deduced: Option<MangleType> = None;
        for e in &sig.returns {
            let this = if keep_refs {
                self.decltype_of_expr(e, scope, depth + 1)?
            } else {
                let t = self.expr_ty(e, scope, depth + 1)?;
                self.decay_for_auto(t)
            };
            match &deduced {
                None => deduced = Some(this),
                Some(prev)
                    if crate::cpp::template::type_key(prev)
                        != crate::cpp::template::type_key(&this) =>
                {
                    return None;
                },
                Some(_) => {},
            }
        }
        deduced
    }

    /// 折出的类型是否可以记进节点: 依赖名 / 未推导的 `auto` / 仍带未折 `decltype`
    /// 的树都不行 —— 它们不是「那个类型」, 记下去就是把不同事实塌成一个键。
    fn type_foldable(&self, t: &MangleType) -> bool {
        if crate::cpp::template::type_mentions_name(t, &self.formal_names) {
            return false;
        }
        !self.type_has_unresolved(t, 0)
    }

    fn type_has_unresolved(&self, t: &MangleType, depth: u32) -> bool {
        if depth >= 16 {
            return true;
        }
        match t {
            MangleType::Auto | MangleType::DecltypeAuto => true,
            MangleType::DecltypeOf(d) => !d.has_denotation(),
            MangleType::Pointer { to, .. }
            | MangleType::Reference { to, .. }
            | MangleType::RvalueReference { to, .. }
            | MangleType::Complex(to)
            | MangleType::Array(to, _)
            | MangleType::ArrayDyn(to, _)
            | MangleType::Qualified { to, .. } => self.type_has_unresolved(to, depth + 1),
            MangleType::Function { ret, params } => {
                self.type_has_unresolved(ret, depth + 1)
                    || params.iter().any(|p| self.type_has_unresolved(p, depth + 1))
            },
            MangleType::Template { args, .. } | MangleType::VariadicPack(args) => {
                args.iter().any(|a| self.type_has_unresolved(a, depth + 1))
            },
            MangleType::TplMember { args, tail, .. } => {
                args.iter().any(|a| self.type_has_unresolved(a, depth + 1))
                    || tail.iter().any(|s| {
                        s.args
                            .iter()
                            .any(|a| self.type_has_unresolved(a, depth + 1))
                    })
            },
            MangleType::NtExpr(_, ops) => {
                ops.iter().any(|a| self.type_has_unresolved(a, depth + 1))
            },
            MangleType::MemberPointer { class, pointee, .. } => {
                self.type_has_unresolved(class, depth + 1)
                    || self.type_has_unresolved(pointee, depth + 1)
            },
            _ => false,
        }
    }

    /// D317: 预折趟登记一个局部变量 (auto 推导 + 声明头 cv)。
    fn declare_stmt_var(
        &mut self,
        ty: &MangleType,
        name: &str,
        init: Option<&CppExpr>,
        is_const: bool,
        is_volatile: bool,
    ) {
        if !self.resolve_decltype_only {
            self.declare_var(name, ty);
            return;
        }
        let deduced = match ty {
            MangleType::Auto | MangleType::DecltypeAuto => init
                .and_then(|e| self.deduce_auto_type(ty, e))
                .unwrap_or_else(|| ty.clone()),
            MangleType::Qualified { to, .. }
                if matches!(**to, MangleType::Auto | MangleType::DecltypeAuto) =>
            {
                init.and_then(|e| self.deduce_auto_type(ty, e))
                    .unwrap_or_else(|| ty.clone())
            },
            other => other.clone(),
        };
        let object_cv = CvBits {
            is_const,
            is_volatile,
        };
        let eff = if object_cv.is_none()
            || matches!(
                deduced,
                MangleType::Reference { .. } | MangleType::RvalueReference { .. }
            ) {
            deduced
        } else {
            MangleType::qualified(object_cv, Box::new(deduced))
        };
        self.declare_var(name, &eff);
    }

    /// D317: 走查一棵类型/实参树, 把每个**还没折过**的 `decltype` 节点按它操作数在当前
    /// 作用域里命名的那个实体的声明类型记进节点 (真源
    /// [`crate::cpp::mangle::DeferredDecltype::record_denoted`]; 节点在 AST 克隆之间共享
    /// 同一个 `Rc`, 所以这一趟写完, 实例化键与 sema 的查找键读到的就是同一个答案)。
    ///
    /// 递归覆盖所有能装下子类型的形状 (与 `substitute_type` / `fold_arg` 同一份穷尽性);
    /// 折出的类型本身也走一遍 —— typedef 链 (`myint c; decltype(c)`) 里可能还埋着一个
    /// decltype。深度上界 16 与 parser 的 `expand_alias_type` 同口径, 自指形态只会停在
    /// 「未折」。
    fn record_decltype_arg(&mut self, ty: &MangleType, depth: u32) {
        if depth >= 16 {
            return;
        }
        match ty {
            MangleType::DecltypeOf(d) => {
                if d.has_denotation() {
                    return;
                }
                // D317: 操作数不再只认裸名 —— [expr.decltype]/3-6 对字面量、调用、
                // 二元式各有规则 (`decltype(0)` / `decltype(f(x))` / `decltype(a1+a2)`)。
                // 类型推断拿不准时保持未折, 外层按未折形态比对 = 诚实的不匹配。
                let Some(t) = self.decltype_of_deferred(d, &HashMap::new(), depth + 1) else {
                    if std::env::var_os("DCC_D317_DEBUG").is_some() {
                        eprintln!("[d317] unfold decltype({})", d.text);
                    }
                    return;
                };
                if std::env::var_os("DCC_D317_DEBUG").is_some() {
                    eprintln!(
                        "[d317] decltype({}) -> {}",
                        d.text,
                        crate::cpp::template::type_key(&t)
                    );
                }
                // 折出的类型自己还可能藏着 decltype (typedef 链), 先让内层折完;
                // 仍带未推导 `auto` / 依赖名的树不许记 (那不是「这个类型」)。
                self.record_decltype_arg(&t, depth + 1);
                if !self.type_foldable(&t) {
                    return;
                }
                d.record_denoted(t);
            },
            MangleType::Pointer { to, .. }
            | MangleType::Reference { to, .. }
            | MangleType::RvalueReference { to, .. }
            | MangleType::Complex(to)
            | MangleType::Array(to, _) => self.record_decltype_arg(to, depth + 1),
            MangleType::ArrayDyn(to, bound) => {
                self.record_decltype_arg(to, depth + 1);
                if let Some(b) = bound.deferred() {
                    self.record_decltype_in_expr(&b.expr, depth + 1);
                }
            },
            MangleType::Function { ret, params } => {
                self.record_decltype_arg(ret, depth + 1);
                for p in params {
                    self.record_decltype_arg(p, depth + 1);
                }
            },
            MangleType::Template { args, .. } | MangleType::VariadicPack(args) => {
                for a in args {
                    self.record_decltype_arg(a, depth + 1);
                }
            },
            MangleType::TplMember { args, tail, .. } => {
                for a in args {
                    self.record_decltype_arg(a, depth + 1);
                }
                for seg in tail {
                    for a in &seg.args {
                        self.record_decltype_arg(a, depth + 1);
                    }
                }
            },
            MangleType::NtExpr(_, operands) => {
                for a in operands {
                    self.record_decltype_arg(a, depth + 1);
                }
            },
            MangleType::MemberPointer { class, pointee, .. } => {
                self.record_decltype_arg(class, depth + 1);
                self.record_decltype_arg(pointee, depth + 1);
            },
            // D317: 顶层 cv 不改变操作数折叠, 但内层仍可能藏着 decltype。
            MangleType::Qualified { to, .. } => self.record_decltype_arg(to, depth + 1),
            _ => {},
        }
    }

    /// D317: 走查一棵**表达式**里挂在节点自身的类型 (实参位上的 decltype 也在这里:
    /// `is_same<int, decltype(c)>::value` 的实参表挂在 `TplStaticAccess` 上, 而
    /// `TypeTrait` / `Cast` / `sizeof T` 的类型操作数同样可以是 decltype)。
    ///
    /// 表达式**子树**由既有收集器逐臂带进 `collect_template_refs_from_type`, 那一处在
    /// 预折趟里直接转类型走查 (见那里的 D317 臂), 所以这里只补「节点自己带的类型」这一
    /// 层, 不重写第二份遍历。
    fn record_decltype_in_expr(&mut self, e: &CppExpr, depth: u32) {
        if depth >= 16 {
            return;
        }
        match e {
            CppExpr::Cast(t, _)
            | CppExpr::TypeidType(t)
            | CppExpr::TypeTrait { ty: t, .. }
            | CppExpr::TypedInitList { ty: t, .. } => self.record_decltype_arg(t, depth + 1),
            CppExpr::StaticCast { ty, .. }
            | CppExpr::ConstCast { ty, .. }
            | CppExpr::ReinterpretCast { ty, .. }
            | CppExpr::DynamicCast { ty, .. } => self.record_decltype_arg(ty, depth + 1),
            CppExpr::TemplateIdent { args, .. } | CppExpr::TplStaticAccess { args, .. } => {
                for a in args {
                    self.record_decltype_arg(a, depth + 1);
                }
            },
            CppExpr::Sizeof(crate::cpp::parser::SizeofArg::Type(t)) => {
                self.record_decltype_arg(t, depth + 1);
            },
            // D358: `alignof (type-id)` 的类型操作数与 `sizeof` 同处，登记口径相同。
            CppExpr::Alignof(crate::cpp::parser::SizeofArg::Type(t)) => {
                self.record_decltype_arg(t, depth + 1);
            },
            CppExpr::DecltypeQualified { decl, .. } => {
                // 前缀的操作数同样是一处 `decltype(expr)`: 折得出就折, 折不出照旧交
                // sema 那条权威 (`Sema::resolve_decltype_qualified`), 这里不抢答。
                if !decl.has_denotation() {
                    if let CppExpr::Ident(n) = &decl.expr {
                        if let Some(t) = self.lookup_decltype_operand(n) {
                            decl.record_denoted(t.clone());
                            self.record_decltype_arg(&t, depth + 1);
                        }
                    }
                }
            },
            _ => {},
        }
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
            CppDecl::Typedef { target, name, .. } => {
                if !matches!(target, MangleType::Class(n) if n == name) {
                    out.entry(name.clone()).or_insert_with(|| target.clone());
                }
            },
            CppDecl::Namespace { body, .. } | CppDecl::InlineNamespace { body, .. } => {
                collect_scope_typedefs(body, out);
            },
            // D(opts-diagnostic): 类体里的**成员 typedef** 同样要进这张别名表。
            // `json::object` 把 `typedef hash_map<char*, value*, …> map_t;` 写进
            // private 段, 再以 `map_t m_map;` 按值持有 ([class.mem])。成员声明收集
            // 只看得到 `Class("map_t")`, D195 的别名穿透 (`collect_template_refs_
            // from_type` 的 `Class` 臂) 查这张表; 旧版只递归 Namespace, 类内 typedef
            // 不在表里 ⇒ 穿透断链 ⇒ 那枚 hash_map 实例永远不登记, 到
            // `object::is_empty() { return m_map.is_empty(); }` 只剩
            // `invalid use of incomplete type '__dcc_template_hash_map_…'`。
            // `or_insert_with` 与 TU 级同口径保留首次 (同名成员 typedef 只在收不到时
            // 少触发一次实例化, 不会造错实体); `alias_depth` 上限仍防自指。
            CppDecl::Class(c) => collect_scope_typedefs(&c.members, out),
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
        CppDecl::GlobalVar {
            ty,
            name,
            init,
            is_const,
            is_volatile,
            ..
        } => {
            // D317: 预折这一趟把顶层变量名记进**最外层**作用域 —— `decltype(g)` 写在
            // 任何一个使用点上都必须认得到它, 而按源码次序进入正好复现
            // [basic.scope.namespace] 的「声明之前不可见」。正常收集趟不动这张表。
            // 声明头的 cv 属于对象自身 (`const int g` 的 const), `decltype(g)` 要它。
            if out.resolve_decltype_only {
                let object_cv = CvBits {
                    is_const: *is_const,
                    is_volatile: *is_volatile,
                };
                let ty = if object_cv.is_none()
                    || matches!(ty, MangleType::Reference { .. } | MangleType::RvalueReference { .. })
                {
                    ty.clone()
                } else {
                    MangleType::qualified(object_cv, Box::new(ty.clone()))
                };
                out.declare_global_for_decltype(name, &ty);
            }
            collect_template_refs_from_type(ty, done, out, Need::Complete);
            // 初始化式里的模板实例 (`int a = is_pointer<int*>::value;`) 同样是**使用点**:
            // 不走表达式遍历就不会触发实例化, sema 随后找不到那个类符号,
            // 只能报 `undeclared tpl static access: value`。
            if let Some(e) = init {
                collect_template_refs_from_expr(e, done, out);
            }
        },
        CppDecl::FreeFn {
            ret, params, body, name, ..
        } => {
            // D199: 返回类型与按值形参的完整性都由「声明 vs 定义」这一个判据决定,
            // 见 `fn_needs`。旧版把返回类型无条件 `Deferred`, 正是
            // `answer<1> g() { return answer<1>(); }` 那一墙的根因。
            // D360: 但 `Deferred` 说的是「**声明处**不要求完整」, 不是「永远不要求」——
            // 返回类型先记进表, 使用点 (`f().m`) 才按 Complete 索要它。
            out.declare_fn_ret(name, ret);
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
            // D317: 类体是一层**独立**作用域 ([class.member.lookup]/1: 类内名字在整段
            // 类体里都可见, 包括声明之前)。预折这一趟压上这一层, 于是成员函数体里的
            // 非限定 `decltype(m)` 认得 `m`, 而别的类里同名的 `m` 绝不串味 —— 不压层就
            // 会把成员安到全局层, 两个类各有一个同名不同类型的成员时静默折错。
            out.push_var_scope(Vec::new());
            // D1085 [class.member.lookup]/1 + [temp.inst]/2: 类内 typedef 在本类**整段**
            // 类体 (含稍后声明与嵌套类) 里都可见。引用收集器的别名穿透此前只认全局
            // 别名表与块作用域别名表, 类成员 typedef 落进这两张表的缝里 —— 实测
            // `text_art/table.h:82` 的 `typedef rect<class table> rect_t;` 被
            // `table.h:120` 的 `cell_placement::m_rect` (类型写成 `rect_t`) 引用时,
            // `collect_template_refs_from_type` 把 `Class("rect_t")` 当普通类名叶子,
            // `rect<table>` 的实例化请求从未发出 ⇒ sema 只见到一枚前向类, 合成隐式
            // 拷贝构造撞 `class scope not found for ctor init`, 报
            // `no matching function for call to '__dcc_template_rect_text_art_table::
            // __dcc_template_rect_text_art_table(__dcc_template_rect_text_art_table)'
            // while initializing member 'm_rect'` (table/widget/tree-widget 三 TU 榜首)。
            // 把成员 typedef 登记进这一层别名作用域 (与块别名同一张表/同一份穿透真源),
            // `m_rect` 于是按目标 `rect<table>` 发一次**完整**实例化请求 —— 别名只是
            // 另一个名字, 谁在类体内用了它, 完整性要求就穿透到谁 ([temp.inst]/2)。
            for m in &c.members {
                if let CppDecl::Typedef { name, target, .. } = m {
                    out.declare_local_alias(name, target);
                }
            }
            for m in &c.members {
                collect_template_refs_from_decl(m, done, out);
            }
            out.pop_var_scope();
            out.resume_ns_chain(saved);
        },
        CppDecl::MemberVar { ty, name, init, .. } => {
            // D317: 成员名进的是**类层** (见上面 Class 臂), 只在预折趟里记。
            if out.resolve_decltype_only {
                out.declare_var(name, ty);
            }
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
            ret, params, body, name, ..
        } => {
            // D199: 与自由函数同口径 (类内声明的返回/按值形参不要求完整,
            // 类外定义要求) —— 见 `fn_needs`。
            // D(opts-diagnostic): 与 FreeFn 一样登记返回类型, 供调用点
            // (`f().m`, `auto x = f(); x.release()`) 按 Complete 索要。纯虚函数
            // `make_per_format_buffer()` 的 `unique_ptr<diagnostic_per_format_buffer>`
            // 返回类型此前没进表, 调用点的 `.release()` 无从发起完整性请求。
            out.declare_fn_ret(name, ret);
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
        // D315: `static_assert` 的条件是一个**使用点**, 而本函数原先没有这一臂,
        // 于是条件里的 template-id 从不登记, 实例化引擎根本不开那个类。折叠器
        // 拿不到值, 而 `check_static_assert` 对折不出的条件**只警告并判过** ——
        // 结果是一条 assert 都没被检查。实测当前 12 块过闸的 configure 探针里有
        // 9 块这样空过 (共 22 条未求值), 最小复现:
        // ```cpp
        // template <class T> struct Q { static constexpr int v = 1; };
        // static_assert(Q<int>::v == 1, "");   // ⇒ not evaluatable, not checked
        // ```
        // g++ 折成 1 并真的检查。体内那一形**不需要**第二条臂:
        // `collect_template_refs_from_stmt` 的 `CppStmt::Decl(d)` 已经转进本函数。
        CppDecl::StaticAssert { condition, .. } => {
            collect_template_refs_from_expr(condition, done, out);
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
/// D451: 收集一条 `MangleType` 里出现的**所有类名** (实参子树 / 限定链头段与链接实参 /
/// 数组元素 / 指针与引用所指 / 函数签名)。
///
/// 用途只有一个: 交给 [`TplResolver::note_nested_entity_deps`] 逐名问注册表「这是不是
/// 某枚实例的嵌套类」。它与 [`collect_template_refs_from_type`] 的差别是**故意的**:
/// 那一趟发的是实例化请求 (要 `done`/`need` 两处判据与 key 计算), 这一趟只取名字,
/// 不产生任何请求, 也就不会把「不要求完整的指针目标」升级成落位约束 (D317 的教训)。
fn collect_class_names_in_type(t: &MangleType, out: &mut Vec<String>) {
    match t {
        MangleType::Class(n) => out.push(n.clone()),
        MangleType::Template { name, args } => {
            out.push(name.clone());
            for a in args {
                collect_class_names_in_type(a, out);
            }
        },
        MangleType::TplMember { name, args, tail } => {
            out.push(name.clone());
            for a in args {
                collect_class_names_in_type(a, out);
            }
            for l in tail {
                for a in &l.args {
                    collect_class_names_in_type(a, out);
                }
            }
        },
        MangleType::Pointer { to, .. }
        | MangleType::Reference { to, .. }
        | MangleType::RvalueReference { to, .. }
        | MangleType::Array(to, _)
        | MangleType::ArrayDyn(to, _) => collect_class_names_in_type(to, out),
        MangleType::Function { ret, params } => {
            collect_class_names_in_type(ret, out);
            for p in params {
                collect_class_names_in_type(p, out);
            }
        },
        MangleType::NtExpr(_, ops) => {
            for o in ops {
                collect_class_names_in_type(o, out);
            }
        },
        // D317: 顶层 cv 不引入新的类名。
        MangleType::Qualified { to, .. } => collect_class_names_in_type(to, out),
        _ => {},
    }
}

fn collect_template_refs_from_type(
    ty: &MangleType,
    done: &HashSet<String>,
    out: &mut RefSink,
    need: Need,
) {
    // D317: 预折这一趟走的是**整棵类型树**, 不受 `need` (完整性) 与 `done` (已入表)
    // 两处短路约束 —— 那两个判据说的是「要不要再发一次实例化请求」, 而折叠只是给
    // 节点补上它本来就有的答案。`record_decltype_arg` 幂等 (已折过的节点直接返回)。
    if out.resolve_decltype_only {
        out.record_decltype_arg(ty, 0);
        return;
    }
    match ty {
        MangleType::Template { name, args } => {
            // D195: 不要求完整类型的位置 (别名目标 / 指针所指 / 声明的返回类型…)
            // 不触发隐式实例化, 整棵子树跳过 —— 内层实参只在外层真被实例化时才要。
            // 必须先于 `done` 判: 否则「已实例化过 + 不要求完整」这一组会因 D246
            // 补推一条引用, 把根本不要求完整的指针目标也变成落位约束。
            if need == Need::Deferred {
                // 外层 template-id 仍按 D195 推迟; 但**嵌套 template-id 实参**是另一枚
                // 独立的特化。它只以这个形态出现时 (`typedef generic_wide_int
                // <widest_int_storage<131072>> widest_int;` 后面再无完整性使用点),
                // 外层永远等不到实例化, sema 只剩 `invalid use of incomplete type
                // '__dcc_template_generic_wide_int_t_widest_int_storage_n131072'`。
                // 只给内层发请求并标记它来自延迟位置: 结算处据此跳过「带基类子句、
                // 基类此刻还没定义」的那一类, D195 的墙不破。
                let before = out.items.len();
                for a in args {
                    if matches!(a, MangleType::Template { .. }) {
                        collect_template_refs_from_type(a, done, out, Need::Complete);
                    }
                }
                for it in &mut out.items[before..] {
                    it.deferred_nested = true;
                }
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
        MangleType::Pointer { to: t, .. }
        | MangleType::Reference { to: t, .. }
        // D311: 右值引用同样永远不需要所指类型完整 ([basic.types]/4), 与 `T&` 同数。
        | MangleType::RvalueReference { to: t, .. } => {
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
            // D1099 [dcl.typedef]/1 + [temp.inst]/2: **限定写的成员别名**也要穿透。
            //
            // 根因: D195 的别名穿透只查两张表 —— `aliases` (TU / 命名空间级, **裸名**键)
            // 与 `lookup_local_alias` (块作用域, 裸名键)。**类成员 typedef** 走的是
            // 第三张表 (`TemplateRegistry::member_typedefs`, 键 = `Owner::member`),
            // 收集期根本看不见 ⇒ 使用点写 `canvas::range_t` (成员别名) 时穿透断链 ⇒
            // 那枚特化**一次实例化请求都不发** ⇒ sema 侧它只是枚从不完整的前向类 ⇒
            // `invalid use of incomplete type '__dcc_template_range_text_art_canvas'`
            // (TU `theme` / `ruler` / `table` / `widget` / `canvas` 一族)。
            //
            // 复现 (14 行, `/tmp/d1091/gapT.cpp`):
            //   namespace text_art {
            //   template <class T> struct range { … };
            //   class canvas { public: typedef range<class canvas> range_t; }; }
            //   using namespace text_art;
            //   void f (canvas::range_t r) { (void) r.get_min (); }
            // g++ 通过; 旧 dcc 报上面那条 incomplete。同一份源码把 `canvas::range_t`
            // 改成**裸名** `range_t` 放进类作用域就通过 ⇒ 差别只在「限定写 + 成员别名」。
            //
            // 判据: **只认带 `::` 的名字** (限定形态), 且只查 `member_typedefs` 的
            // **精确键** —— 该表已同时登记完整限定形态 (`text_art::canvas::range_t`)
            // 与短形态 (`canvas::range_t`), 与 `plain_classes` 同规 (短名先登记者赢)。
            // 裸名一律不走这一支 (裸名的成员别名归 [`TplEnv::class_typedefs`] 与
            // `member_alias_status` 那条既有链管), 免得两套口径抢同一份事实。
            // 深度上限复用既有的 `alias_depth` (自指别名兜底), 不另立一套。
            if n.contains("::") {
                if let Some(target) = out.member_aliases.get(n.as_str()).cloned() {
                    if out.alias_depth < 8 {
                        out.alias_depth += 1;
                        collect_template_refs_from_type(&target, done, out, need);
                        out.alias_depth -= 1;
                    }
                }
            }
            let target = out.aliases.get(n.as_str()).cloned();
            if let Some(target) = target {
                if out.alias_depth < 8 {
                    out.alias_depth += 1;
                    collect_template_refs_from_type(&target, done, out, need);
                    out.alias_depth -= 1;
                }
            }
            // [basic.scope.block]: 块作用域别名遮蔽同名全局名, 所以先查局部表;
            // 目标里携带的引用 (如 `poly_result<…>`) 与全局别名穿透同一姿态。
            if let Some(target) = out.lookup_local_alias(n) {
                if out.alias_depth < 8 {
                    out.alias_depth += 1;
                    collect_template_refs_from_type(&target, done, out, need);
                    out.alias_depth -= 1;
                }
            }
            // D(opts-diagnostic): 扁平化的模板实例类名 (如 `__dcc_template_std_pair_…`、
            // `replace_template_type` 把成员类型摊平成 `MangleType::Class("__dcc_template_*")`),
            // 在此前的别名表里查不到, 于是它本应建立的「实例依赖边」(例:
            // `std::array<std::pair<…>>` → `std::pair<…>`) 从未登记 ⇒ 发射序把
            // `std::pair` 排到 `std::array` 之后 ⇒ `require_complete_type` 报
            // incomplete (`opts-diagnostic` 的 `std::array<std::pair<…>>`)。这里对实例
            // 类名补推一条引用, 与 `Template` 臂同口径, 让依赖图把 producer 排到
            // consumer 之前。空实参表足矣: 依赖以摊平实例名为键, 与 `Template` 臂
            // `push_ref(name, args)` 的 `name` 维度一致。
            if crate::cpp::template::is_instance_class_name(n) {
                out.push_ref(n, &[]);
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
        CppStmt::LocalVar {
            ty,
            name,
            init,
            is_const,
            is_volatile,
            qual_path,
        }
        | CppStmt::StaticLocal {
            ty,
            name,
            init,
            is_const,
            is_volatile,
            qual_path,
        } => {
            // D1102: 源上写的是**限定写的类成员 typedef** (`canvas::size_t`) ⇒ 那一枚
            // 特化必须被**隐式实例化** ([temp.inst]/2)。D1099 的收集支只认**类型树里**
            // 的限定形态, 而 AST 里的拼写是末段裸名 (D612) ⇒ 属主靠 `qual_path`
            // 这一格补上 (真源 = 注册表的成员别名表, 与 D1099 那一支**同一张**)。
            if let Some(q) = qual_path {
                if q.contains("::") {
                    if let Some(target) = out.member_aliases.get(q).cloned() {
                        if out.alias_depth < 8 {
                            out.alias_depth += 1;
                            collect_template_refs_from_type(&target, done, out, Need::Complete);
                            out.alias_depth -= 1;
                        }
                    }
                }
            }
            // D317: 预折趟要的是**对象真实的类型**: `auto ac = c;` 的类型是初值推导
            // 出来的 int, 声明头的 `const` 是对象顶层 cv —— 两者都必须在登记名字之前
            // 落位, 否则 `decltype(ac)` 读到的是 `auto` (一律拒绝) 或丢了 cv。
            out.declare_stmt_var(ty, name, init.as_ref(), *is_const, *is_volatile);
            collect_template_refs_from_type(ty, done, out, Need::Complete);
            if let Some(e) = init {
                collect_template_refs_from_expr(e, done, out);
                // D(opts-diagnostic): `auto x = f();` 且 f 是纯虚函数 (返回类型只有
                // 声明、定义在别的 TU) 时, 正常收集趟把 x 记成裸 Auto, `.release()`
                // 的成员访问无从发起返回类型的完整性请求 ⇒ unique_ptr 实例从未合成。
                // 这里只对「auto + 直接调用 + 返回类型在 fn_rets 唯一」这一窄形补请求,
                // 并把变量类型覆盖成真实返回类型 (供成员访问解析)。不放宽到所有 Call
                // —— 那会让大量新实例挤进工作表、改变发射顺序 (实测 vec_prefix 被排到
                // va_heap_reserve 之后)。collect_template_refs_from_type 的 Need::Complete
                // 分派仍保证 Pointer/Reference 返回类型降为 Deferred, 不破 D195。
                if matches!(ty, MangleType::Auto | MangleType::DecltypeAuto) {
                    if let CppExpr::Call(callee, _) = e {
                        let cname = match &**callee {
                            CppExpr::Ident(n)
                            | CppExpr::Member(_, n)
                            | CppExpr::PtrMember(_, n)
                            | CppExpr::QualifiedAccess(_, n) => Some(n.as_str()),
                            _ => None,
                        };
                        if let Some(ret) = cname.and_then(|n| out.lookup_fn_ret(n)) {
                            out.declare_var(name, &ret);
                            collect_template_refs_from_type(&ret, done, out, Need::Complete);
                        }
                    }
                }
            }
        },
        // D260 [dcl.typedef]/1: 块作用域别名声明的目标类型是一个**使用点** ——
        // `typedef std::pair<mem_location *, mem_usage *> mem_pair_t;` 若不在这里
        // 登记, 该特化永远不会进实例化工作表, 后面的 `const mem_pair_t f` 只能撞上
        // incomplete/unknown。别名不引入对象, 所以不进词法变量表。
        CppStmt::Typedef { names } => {
            for (n, ty, _) in names {
                collect_template_refs_from_type(ty, done, out, Need::Complete);
                // [basic.scope.block]: 别名对本层及内层的**后续**使用点可见。登记
                // 在目标收集之后, 自指别名不会在登记那一刻递归展开。
                out.declare_local_alias(n, ty);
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
        // G(opts-diagnostic): range-based for 与 `For`/`Switch` 同一口径 —— 循环变量
        // 声明、范围表达式、循环体都是使用点, 缺这一臂会把整枚 RangeFor 当
        // `_ => {}` 静默吞掉, 于是体内的 `static const std::array<std::pair<…>, N>`
        // 类型永不进实例化工作表, 实例类只有前向声明没有 def →
        // `invalid use of incomplete type '__dcc_template_std_array_…'`
        // (`gcc/opts-diagnostic.cc:450` 的 `value_names`, 与 D249 记的 Switch 同款)。
        // 循环变量有自己的一层作用域 ([stmt.ranged]/1), 出循环即失效 —— 与 For 臂一致。
        CppStmt::RangeFor {
            decl,
            range_expr,
            body,
            ..
        } => {
            out.push_var_scope(Vec::new());
            collect_template_refs_from_stmt(decl, done, out);
            collect_template_refs_from_expr(range_expr, done, out);
            collect_template_refs_from_body(body, done, out);
            out.pop_var_scope();
        },
        // D249: `switch` 与 `if`/`while`/`for` 同一口径 —— 选择表达式与每个 `case` 值、
        // 每个分支体都要下钻。缺这一臂会把整枚 switch 体当 `_ => {}` 静默吞掉, 于是
        // 分支体里用到的模板实例 (`gcc/opts-common.cc` 的 `set_option` 在
        // `case CLVC_DEFER:` 里 `vec<cl_deferred_option> *v = …; v = XCNEW (vec<…>);`)
        // 永远进不了实例化工作表, 使用点只能撞 `invalid use of incomplete type
        // '__dcc_template_vec_cl_deferred_option'` (同 D249 记过的 `v->space` 那种
        // 静默丢失使用点的形状)。
        CppStmt::Switch { expr, arms, .. } => {
            collect_template_refs_from_expr(expr, done, out);
            for (case, body) in arms {
                if let Some(c) = case {
                    collect_template_refs_from_expr(c, done, out);
                }
                collect_template_refs_from_body(body, done, out);
            }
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
    // D317: 预折这一趟先吃下**挂在表达式节点自身的类型** (`Cast(ty, _)` /
    // `TypeTrait { ty }` / `sizeof T` / template-id 的实参表) —— 下面那些臂只把子表达式
    // 与类型操作数转进 `collect_template_refs_from_type`, 没有这一句就会漏掉「表达式
    // 节点带类型而没有专门臂」的那一族。既有臂照常递归, 于是子表达式里的实参表也能
    // 折到; 两处都幂等 (已折过的 decltype 节点直接返回)。
    if out.resolve_decltype_only {
        out.record_decltype_in_expr(e, 0);
    }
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
            // D360: 被访问的对象是**调用结果**时 (`hash_table_usage ().register_descriptor (…)`),
            // 它的类型写在被调函数的返回类型里, 不在任何名字上。判据与下面 `Ident` 那一支
            // 逐字同法 (剥引用层按 [expr.ref]/4, `->` 再剥一层指针), 只有类型来源不同。
            if let Some(n) = RefSink::called_fn_name(o) {
                if let Some(declared) = out.lookup_fn_ret(&n) {
                    let target = RefSink::member_access_object_type(e, &declared);
                    collect_template_refs_from_type(&target, done, out, Need::Complete);
                }
            }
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
                    // D360: 这份判据的唯一实现是 [`RefSink::member_access_object_type`] ——
                    // 上面「对象是调用结果」那一支与这里必须走同一个函数, 否则同一句
                    // [expr.ref]/4 就有了两份会漂移的抄本。
                    let target = RefSink::member_access_object_type(e, &declared);
                    collect_template_refs_from_type(&target, done, out, Need::Complete);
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
        // D358: [temp.inst]/2 的用法表里 `alignof` 与 `sizeof` **同样要求完整类型**
        // (D195 那条「仅在 sizeof 里出现的特化永远不完整」的理由在这里逐字成立)，
        // 所以类型操作数也按 Need::Complete 收集。
        CppExpr::Alignof(arg) => match arg {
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
        CppExpr::TplStaticAccess {
            name,
            args,
            tail,
            ..
        } => {
            // D616: 链尾随请求一起下发 —— 头段实例建好之后才能把
            // `{实例}::B<..>` 的成员类模板实例建出来。
            out.push_chain_ref(name, args, tail);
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
            is_extern,
        } => CppDecl::GlobalVar {
            ty: replace_template_type(ty, reg),
            name: name.clone(),
            init: init
                .as_ref()
                .map(|e| replace_template_types_in_expr(e, reg)),
            is_static: *is_static,
            is_volatile: *is_volatile,
            is_const: *is_const,
            is_extern: *is_extern,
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
            param_defaults,
            is_const,
            is_volatile,
        } => CppDecl::FreeFn {
            ret: replace_template_type(ret, reg),
            name: name.clone(),
            params: params
                .iter()
                .map(|(n, t)| (n.clone(), replace_template_type(t, reg)))
                .collect(),
            // D387: 类型改写只动类型树, 默认实参表必须原样带过 (丢了调用点就补不出值)。
            param_defaults: param_defaults.clone(),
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
            // D426: cv 尾缀同样是声明事实, 类型改写原样带过。
            is_const: *is_const,
            is_volatile: *is_volatile,
        },
        CppDecl::Class(c) => {
            // D437 [class.base.init]/2 + [class.name]/2: mem-initializer-id 写成**裸模板名**
            // (`: stor(x)`) 而基类是它的特化 (`: stor<false,true>`) 时, 那个裸名指的就是这枚
            // 直基。这一问只有一个消解点 —— 基类子句的**原始拼写** (`stor`) 与摊平后的实例名
            // (`__dcc_template_stor_n0_n1`) 同时可见的此处。sema 拿不到源模板名 (实例名反推不可靠,
            // 见 template.rs `INSTANCE_NAME_PREFIX` 注释), 所以不能把这条判据挪到决议端去比字符串。
            // 表: 基类**书写名** → 摊平后的实例名; 同一模板名出现两次 (`: B<int>, B<char>` 而
            // `: B(0)`) 时置 `None` —— g++ 在这种写法上报歧义, 本站宁可让裸名落空、由 sema 响亮报
            // 「没有这个字段」, 也不静默挑一枚。
            let mut base_id_map: HashMap<String, Option<String>> = HashMap::new();
            for base in &c.bases {
                if let Some(args) = &base.template_args {
                    let inst = reg
                        .instance_class_name(&base.name, args)
                        .unwrap_or_else(|| reg.declared_instance_name(&base.name, args));
                    match base_id_map.get_mut(&base.name) {
                        Some(slot) => *slot = None,
                        None => {
                            base_id_map.insert(base.name.clone(), Some(inst));
                        }
                    }
                }
            }
            // 字段名集合: [class.base.init]/9 里类作用域的名字查找**先于**基类 (D425 同一条序),
            // 一枚同名数据成员必须遮住裸模板名基类, 所以此时不许改写它的 mem-init id。
            let field_names: HashSet<&str> = c
                .members
                .iter()
                .filter_map(|m| match m {
                    CppDecl::MemberVar { name, .. } => Some(name.as_str()),
                    _ => None,
                })
                .collect();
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
            let members: Vec<CppDecl> = c
                .members
                .iter()
                .map(|m| {
                    let mut m = replace_template_types_in_decl(m, reg);
                    // D437: 构造的 mem-init id 若写成裸名且命中一枚唯一的特化直基 (且不是字段名),
                    // 在这里就摊成那枚直基的实例名 —— 与上面基类子句同一份算路, 于是 sema 的
                    // `resolve_mem_init_id` 走的是已经代入的名字, 不在决议端新增任何比对。
                    if let CppDecl::Ctor { inits, .. } = &mut m {
                        for init in inits.iter_mut() {
                            if init.template_args.is_some() || field_names.contains(init.name.as_str()) {
                                continue;
                            }
                            if let Some(Some(inst)) = base_id_map.get(&init.name) {
                                init.name = inst.clone();
                            }
                        }
                    }
                    m
                })
                .collect();
            CppDecl::Class(ClassDecl {
                name: c.name.clone(),
                align: Vec::new(),
                is_struct: c.is_struct,
                is_union: c.is_union,
                bases: new_bases,
                members,
                member_access: c.member_access.clone(),
            })
        },
        // D203: typedef / using 别名目标也是类型, 必须和字段类型走同一条 `replace_template_type`
        // 归一 (填默认尾部实参 + 折成实例名)。否则成员 typedef (`mem-stats.h` 的
        // `reverse_mem_map_t = hash_map<const void*, mem_usage_pair<T>>`) 的目标停在
        // 2 实参 `Template` 形态, 方法体/签名里用它时只能按源码拼写 `hash_map<void*,
        // mem_usage_pair<…>>` 去查符号, 撞 `unknown type name` (GCC `vec.cc` 的
        // `mem_alloc_description<vec_usage>` 正是这条)。
        CppDecl::Typedef { name, target, body_cv } => CppDecl::Typedef {
            name: name.clone(),
            target: replace_template_type(target, reg),
            body_cv: *body_cv,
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
            param_defaults,
            is_pure_virtual,
        } => CppDecl::MemberFn {
            class: class.clone(),
            ret: replace_template_type(ret, reg),
            name: name.clone(),
            params: params
                .iter()
                .map(|(n, t)| (n.clone(), replace_template_type(t, reg)))
                .collect(),
            param_defaults: param_defaults.clone(),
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
            // D578: 改写/实例化/合并不动「这条声明写的是 `= 0`」这一位。

            is_pure_virtual: *is_pure_virtual
        },
        CppDecl::Ctor {
            class,
            params,
            param_defaults,
            inits,
            body,
            is_virtual,
            is_explicit,
            is_noexcept,
            is_inline,
            is_ctor_template,
            is_defaulted,
        } => CppDecl::Ctor {
            class: class.clone(),
            params: params
                .iter()
                .map(|(n, t)| (n.clone(), replace_template_type(t, reg)))
                .collect(),
            param_defaults: param_defaults
                .iter()
                .map(|d| crate::cpp::parser::ParamDefault {
                    leaf: d.leaf.as_ref().map(|e| replace_template_types_in_expr(e, reg)),
                    raw: d.raw.as_ref().map(|e| replace_template_types_in_expr(e, reg)),
                })
                .collect(),
            inits: inits
                .iter()
                .map(|i| {
                    // D436: mem-initializer-id 写成 template-id (`: stor<false,true>(x)`)
                    // 时, 把它摊成实例名 —— 与**基类子句同一条算路** (上面 `CppDecl::Class`
                    // 臂的 `reg.instance_class_name(...).unwrap_or_else(declared_instance_name)`),
                    // 于是 sema 的 `resolve_mem_init_id` 拿到的名字与基类表里那一枚是同一个
                    // 实体, 不需要在决议端再比一次 `<…>` 拼写。摊平之后清空 `template_args`
                    // (与基类一致), 后续只认这条已代入的名字。
                    let (name, template_args) = match &i.template_args {
                        Some(args) => (
                            reg.instance_class_name(&i.name, args)
                                .unwrap_or_else(|| reg.declared_instance_name(&i.name, args)),
                            None,
                        ),
                        None => (i.name.clone(), None),
                    };
                    crate::cpp::parser::CppCtorInit {
                        name,
                        template_args,
                        args: i
                            .args
                            .iter()
                            .map(|e| replace_template_types_in_expr(e, reg))
                            .collect(),
                        braces: i.braces,
                    }
                })
                .collect(),
            body: replace_template_types_in_body(body, reg),
            is_virtual: *is_virtual,
            is_explicit: *is_explicit,
            is_noexcept: *is_noexcept,
            // D175: 类型替换不改链接性 (见上面 FreeFn 臂的同一依据)。
            is_inline: *is_inline,
            // D438: 类型替换不改「这是不是一枚成员模板特化」—— 这一位必须跟着克隆走。
            is_ctor_template: *is_ctor_template,
            // D579: `= default` 同样是函数**声明**的性质, 类型替换不改它。
            is_defaulted: *is_defaulted,
        },
        CppDecl::Dtor {
            class,
            body,
            is_virtual,
            is_noexcept,
            is_inline,
            is_defaulted,
            is_pure_virtual,
        } => CppDecl::Dtor {
            class: class.clone(),
            body: replace_template_types_in_body(body, reg),
            is_virtual: *is_virtual,
            is_noexcept: *is_noexcept,
            // D175: 类型替换不改链接性 (见上面 FreeFn 臂的同一依据)。
            is_inline: *is_inline,
            // D302: `= default` 是函数**声明**的性质, 类型替换不改它。
            is_defaulted: *is_defaulted,
            // D578: 改写/实例化/合并不动「这条声明写的是 `= 0`」这一位。

            is_pure_virtual: *is_pure_virtual
        },
        // `D535`: 类型替换不改别名体的顶层 cv (`typedef volatile int type;` 实例化后仍是
        // `volatile int`), 所以这一位要跟着走。
        CppDecl::Typedef { target, name, body_cv } => CppDecl::Typedef {
            target: replace_template_type(target, reg),
            name: name.clone(),
            body_cv: *body_cv,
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
        CppDecl::RawExternC(blk, inner) => {
            CppDecl::RawExternC(blk.clone(), replace_template_types_in_decls(inner, reg))
        },
        // D203: 成员/自由运算符的形参、返回、体都要归一模板实参 (与 MemberFn/FreeFn 同口径)。
        // 否则 `hash_map` 实例的 `operator=(const hash_map&)` / `operator==` 把 `const hash_map&`
        // 形参停在 2 实参 `Template` 形态, 发射时按源码拼写 `hash_map<void*, …>` 查符号撞
        // `unknown type name` (GCC `vec.cc` 的 `mem_alloc_description<vec_usage>` 依赖的
        // `hash_map<const void*, mem_usage_pair<vec_usage>>` 正是这条)。
        CppDecl::OperatorFn {
            class,
            op,
            params,
            body,
            ret,
            is_unary,
            is_static,
            is_inline,
            is_virtual,
            is_const,
            is_explicit,
            is_defaulted,
            is_pure_virtual,
        } => CppDecl::OperatorFn {
            class: class.clone(),
            op: op.clone(),
            params: params
                .iter()
                .map(|(n, t)| (n.clone(), replace_template_type(t, reg)))
                .collect(),
            body: replace_template_types_in_body(body, reg),
            ret: replace_template_type(ret, reg),
            is_unary: *is_unary,
            is_static: *is_static,
            is_inline: *is_inline,
            is_virtual: *is_virtual,
            is_const: *is_const,
            is_explicit: *is_explicit,
            is_defaulted: *is_defaulted,
            is_pure_virtual: *is_pure_virtual,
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
        // D311: 代入保持引用**类别** —— `T&&` 代进去仍是右值引用 (实参自身是引用时
        // 由构造入口按 [dcl.ref]/9 坍缩)。
        MangleType::RvalueReference { to_cv, to: t } => {
            MangleType::rref_cv(*to_cv, Box::new(bind_dependent_qualifier(t, params, args)))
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
///
/// 返回值 = 本次铸出的那些新类型名 (D321: 局部性账本, 见
/// [`TplResolver::minted_body_local_types`])。**为什么由调用方记账而不是在这里直接写进
/// 解析器**: 本函数只拿得到 `&mut ClassDecl`, 拿不到「谁在走这枚实例」; 让铸名点直接写
/// 全局账本就会把「一条请求该不该按只要布局处理」的判定推到两个地方。名字在这里生成、
/// 在唯一的调用点 (工作表主循环) 归档, 判据仍只有一份。
fn recreate_instance_block_scope_classes(c: &mut ClassDecl) -> Vec<String> {
    let mut nested: Vec<CppDecl> = Vec::new();
    let mut minted: Vec<String> = Vec::new();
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
            minted.push(flat.clone());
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
    minted
}

/// D321 [temp.inst]/2: 把一枚**实例类**的成员函数全部降回「纯声明」(丢掉语句体)。
///
/// 只用于实参表里含「实例成员体重铸名」的那种实例 —— 那一枚实例被要求的唯一理由是把
/// 它的**布局**算出来 (`sizeof (vec_embedded)`), 它的成员体在真实 C++ 里根本不会被
/// 实例化, 因为唯一通向那些体的使用点就是产生这条请求的那一枚体本身。
///
/// `CppBody::is_decl = true` 是这条降级的既有出口 (parser.rs 里类内纯声明走的就是它,
/// lower 端据此输出**原型**而不是空 weak 定义, 免得空定义与真正的定义撞成重复符号),
/// 这里复用它, 不新增第三种「有名字没体」的形状。
fn strip_instance_member_bodies(decl: CppDecl) -> CppDecl {
    let CppDecl::Class(mut c) = decl else { return decl };
    for m in c.members.iter_mut() {
        let body = match m {
            // 与 [`recreate_instance_block_scope_classes`] 同一组带体的臂。
            CppDecl::MemberFn { body, .. }
            | CppDecl::OperatorFn { body, .. }
            | CppDecl::Ctor { body, .. }
            | CppDecl::Dtor { body, .. } => body,
            _ => continue,
        };
        if !body.is_decl {
            body.stmts.clear();
            body.is_decl = true;
        }
    }
    CppDecl::Class(c)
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
        CppDecl::Typedef { target, name, body_cv } => CppDecl::Typedef {
            target: b(target),
            name: name.clone(),
            body_cv: *body_cv,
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
            is_extern,
        } => CppDecl::GlobalVar {
            ty: b(ty),
            name: name.clone(),
            init: init.clone(),
            is_static: *is_static,
            is_volatile: *is_volatile,
            is_const: *is_const,
            is_extern: *is_extern,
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
            param_defaults,
            is_const,
            is_volatile,
        } => CppDecl::FreeFn {
            ret: b(ret),
            name: name.clone(),
            params: bp(ps),
            param_defaults: param_defaults.clone(),
            body: body.clone(),
            is_noexcept: *is_noexcept,
            trailing_ret_type: trailing_ret_type.as_ref().map(&b),
            // D-LINKAGE: 纯类型改写, 链接性必须原样带过 (丢了就等于把声明降级
            // 成外部强符号)。
            is_static: *is_static,
            is_inline: *is_inline,
            // D426: cv 尾缀同样是声明事实, 类型改写原样带过。
            is_const: *is_const,
            is_volatile: *is_volatile,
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
            param_defaults,
            is_pure_virtual,
        } => CppDecl::MemberFn {
            class: class.clone(),
            ret: b(ret),
            name: name.clone(),
            params: bp(ps),
            param_defaults: param_defaults.clone(),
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
            // D578: 改写/实例化/合并不动「这条声明写的是 `= 0`」这一位。

            is_pure_virtual: *is_pure_virtual
        },
        CppDecl::Ctor {
            class,
            params: ps,
            param_defaults,
            inits,
            body,
            is_virtual,
            is_explicit,
            is_noexcept,
            is_inline,
            is_ctor_template,
            is_defaulted,
        } => CppDecl::Ctor {
            class: class.clone(),
            params: bp(ps),
            param_defaults: param_defaults.clone(),
            inits: inits.clone(),
            body: body.clone(),
            is_virtual: *is_virtual,
            is_explicit: *is_explicit,
            is_noexcept: *is_noexcept,
            is_inline: *is_inline,
            // D438: 克隆不改「成员模板特化」这一位。
            is_ctor_template: *is_ctor_template,
            // D579: 同上, `= default` 这一位也不随类型改写变。
            is_defaulted: *is_defaulted,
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
            is_explicit,
            is_virtual,
            is_defaulted,
            is_pure_virtual,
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
            is_explicit: *is_explicit,
            is_virtual: *is_virtual,
            // D580: 类型改写不动「这条声明写着 `= default`」这一位。
            is_defaulted: *is_defaulted,
            // D578: 改写/实例化/合并不动「这条声明写的是 `= 0`」这一位。

            is_pure_virtual: *is_pure_virtual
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
        CppDecl::RawExternC(blk, inner) => CppDecl::RawExternC(
            blk.clone(),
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
            // D1102: 保留的这一份 `Template`, **模板名**也要按注册表口径归一。
            //
            // 根因: `normalize_template_id` (template.rs:3881) = `fill_default_args_for_matching
            // (name, fold_args(args))` ⇒ **只归一实参**, 模板名**按书写形态**留着。
            // 而这一份保留下来的 `Template` 之后会被 `class_owner_of` 的 L3 裸公式
            // (`instantiated_class_name(书写名, 实参)`) 拼成实例名 ⇒ 同一枚特化出现
            // **两个身份**: 登记端 `__dcc_template_text_art_size_text_art_canvas`
            // (名字经 `canonical_name`) vs 查找端 `__dcc_template_size_text_art_canvas`
            // (书写形态 `size`) ⇒ 静默查空 (D170 红线: 同一实体两个身份)。
            //
            // 复现: GCC `gcc/text-art/widget.cc` / `table.cc` —— `canvas::size_t` 的
            // 目标 `Template { name: "size", args: [Class("class canvas")] }` 经这一格
            // 保留后, 查找端算出的是**无 `text_art::` 前缀**的那一枚。
            //
            // 判据: 归一只动**名字**, 实参已由 `normalize_template_id` 折过 ⇒ 不重复折;
            // `canonical_name` 的既有纪律是「唯一才归一, 歧义一律不答」(D268/D612 第二半)
            // ⇒ 跨命名空间同名时**原样返回** ⇒ 那一类行为逐字不变。
            MangleType::Template {
                name: reg.canonical_name(name),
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
        // D311: 与上一条同口径 —— 这一层丢了就把 `T&&` 折成 `T&`。
        MangleType::RvalueReference { to_cv, to: t } => {
            MangleType::rref_cv(*to_cv, Box::new(replace_template_type(t, reg)))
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
                .map(|(n, ty, cv)| (n.clone(), replace_template_type(ty, reg), *cv))
                .collect(),
        },
        CppStmt::LocalVar {
            ty,
            name,
            init,
            is_volatile,
            is_const,
            qual_path,
        } => CppStmt::LocalVar {
            ty: replace_template_type(ty, reg),
            name: name.clone(),
            init: init
                .as_ref()
                .map(|e| replace_template_types_in_expr(e, reg)),
            is_volatile: *is_volatile,
            is_const: *is_const,
            qual_path: qual_path.clone(),
        },
        CppStmt::StaticLocal {
            ty,
            name,
            init,
            is_volatile,
            is_const,
            qual_path,
        } => CppStmt::StaticLocal {
            ty: replace_template_type(ty, reg),
            name: name.clone(),
            init: init
                .as_ref()
                .map(|e| replace_template_types_in_expr(e, reg)),
            is_volatile: *is_volatile,
            is_const: *is_const,
            qual_path: qual_path.clone(),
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
                
                    qual_path: None,},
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
                        top_cv: d.top_cv,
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
    let (name, args, tail, member) = match f {
        CppExpr::TplStaticAccess { name, args, tail, member } => {
            (name.clone(), args.clone(), tail.clone(), member)
        },
        _ => return None,
    };
    // D203: 实参表先归一 (折叠依赖常量子式 + 补齐省略的默认实参), 归一后的 key
    // 才与实例化时登记的一致 —— 与 `replace_template_type` 同一顺序, 不可省略。
    let folded = reg.normalize_template_id(&name, &args);
    // D616: 链式 (tail 非空) 与两段形走同一条链解析 —— 链尾成员就是目标类型。
    let mut links = tail;
    links.push(TplSegment::new(member));
    let target = reg.resolve_type_chain(&name, folded.as_slice(), &links)?;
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
        CppExpr::TplStaticAccess { name, args, tail, member } => {
            // D269: 原样保留 TplStaticAccess —— sema 的 build_expr 已经有
            // 完整处理臂 (见 sema.rs L13128), 它能通过 TemplateRegistry
            // 找实例类符号, 再沿基类链取静态成员 (常量 / 函数)。native 预折成
            // `Member(Ident(实例名), member)` 反而绕过了那条路径, 因为 sema 的
            // Member 处理查 `class_symbol_named(实例名)` 时在符号表里找不到 ——
            // 实例类只在 TemplateRegistry 里注册, 不在 sema 符号表里。
            // 实测影响: is_a_helper<cgraph_node *>::test(p) 报
            // `identifier '__dcc_template_...' is not a value (类别 class)`。
            //
            // 链式形 (tail 非空) 仍按 resolve_type_chain 折链尾类 —— 那是类型侧
            // 同一座桥, 解不出就如实保留 (sema 发既有硬错)。
            if tail.is_empty() {
                return e.clone();
            }
            let folded = reg.normalize_template_id(name, args);
            match reg.resolve_type_chain(name, &folded, tail) {
                Some(MangleType::Class(cn)) => {
                    CppExpr::Member(Box::new(CppExpr::Ident(cn)), member.clone())
                },
                _ => e.clone(),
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
            if std::env::var_os("DCC_TPL_DEBUG").is_some() && name.contains("data_free") {
                eprintln!(
                    "[tpl-reuse] TemplateIdent name={} args=[{}]",
                    name,
                    args.iter().map(crate::cpp::template::type_key).collect::<Vec<_>>().join(",")
                );
            }
            match reg.cached_fn_candidate(name, args) {
                Some(idx) => CppExpr::Ident(tplfn_c_name(name, idx, args)),
                None => e.clone(),
            }
        },
        // `new vec<char*>` 的类型文本要折成**实例类名**: sema 的
        // `type_name_to_cxx_type` 只认类名/基础类型, 不认 template-id 文本。
        // 命中实例缓存才换, 落空原样保留 (不猜一个类名)。
        CppExpr::New(ty, as_) => CppExpr::New(
            rewrite_new_ty_spelling(ty, reg),
            as_.iter()
                .map(|a| replace_template_types_in_expr(a, reg))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// `new` 的类型-id 落在字符串里; 把其中的 template-id 折成已实例化的类名。
fn rewrite_new_ty_spelling(name: &str, reg: &TemplateRegistry) -> String {
    let Some((head, inner)) = crate::cpp::template::split_template_id_text(name) else {
        return name.to_string();
    };
    let targs: Vec<MangleType> = crate::cpp::template::split_template_arg_texts(inner)
        .iter()
        .map(|a| mangle_type_from_text(a.trim()))
        .collect();
    let ty = MangleType::Template {
        name: head.to_string(),
        args: targs,
    };
    match replace_template_type(&ty, reg) {
        MangleType::Class(n) => n,
        _ => name.to_string(),
    }
}

/// `rewrite_new_ty_spelling` 的实参文本 → `MangleType`。
///
/// 同时被 `sema::type_name_to_cxx_type` 复用: 把 `new`/枚举底层那一条
/// 「字符串 → 类型」路上碰到的 template-id 拼写也折成结构化 `MangleType`,
/// 下游才能用 `TemplateRegistry::instance_class_name` 归一成已登记实例名
/// (见 D203/D259 系列)。
///
/// D203/D259: 以前的版本只认标量与一层指针, 把 `const void*` 当 `Class("const void*")`
/// 、把嵌套 template-id `mem_usage_pair<vec_usage>` 当 `Class("mem_usage_pair<vec_usage>")`,
/// 于是 `replace_template_type` 折不出已注册的实例名, 落空原样保留 ⇒ `unknown type name:
/// hash_map<void*, …>` (GCC `vec.cc` 的 `new reverse_mem_map_t(...)` 展开成
/// `hash_map<const void*, mem_usage_pair<vec_usage>>` 正是这条)。这里把 cv / 指针 /
/// 嵌套 template-id 都解析成结构化 `MangleType`, 下游才能归一折成实例名。
pub(crate) fn mangle_type_from_text(s: &str) -> MangleType {
    let s = s.trim();
    let (cv, body) = strip_leading_cv(s);
    let body = body.trim();
    // 嵌套 template-id: `mem_usage_pair<vec_usage>`
    if let Some((head, inner)) = crate::cpp::template::split_template_id_text(body) {
        let args: Vec<MangleType> = crate::cpp::template::split_template_arg_texts(inner)
            .iter()
            .map(|a| mangle_type_from_text(a.trim()))
            .collect();
        return MangleType::qualified(cv, Box::new(MangleType::Template { name: head.to_string(), args }));
    }
    // 指针: `const void*` ⇒ 所指带 const (cv 落到 Pointer.to_cv)
    if let Some(inner) = body.strip_suffix('*') {
        let pointee = mangle_type_from_text(inner.trim());
        return MangleType::ptr_cv(cv, Box::new(pointee));
    }
    // D1110: 非类型模板实参的文本形态。sema 从 `hash_set<location_t, false,
    // int_hash<location_t, ((location_t)0), ((location_t)1)>>` 这种**声明拼写**
    // 反查已登记实例时, 这里的实参必须与 native 实例化时的 MangleType 同形 ——
    // 后者是 `NonType(0)/NonType(1)`, 而旧版把 `false` 与带括号的整型常量强转
    // 当 `Class("...")` ⇒ 键里的 `n0/n1` 对不上 ⇒ `unknown type name`
    // (diagnostic-format-text 的 `includes_seen_p`)。只认这两种无歧义写法,
    // 其余文本一字不动 —— 名字解析不能靠猜常量。
    if body == "false" {
        return MangleType::qualified(cv, Box::new(MangleType::NonType(0)));
    }
    if body == "true" {
        return MangleType::qualified(cv, Box::new(MangleType::NonType(1)));
    }
    // 裸十进制整数 (实例名缓存里是 `n0`/`n1` 形态)。与上面两种同属
    // [temp.arg.nontype] 的无歧义写法, 不猜负数/后缀/十六进制等更复杂形态。
    if !body.is_empty() && body.chars().all(|c| c.is_ascii_digit()) {
        if let Ok(v) = body.parse::<i64>() {
            return MangleType::qualified(cv, Box::new(MangleType::NonType(v)));
        }
    }
    if let Some(v) = parse_parenthesized_int_cast(body) {
        return MangleType::qualified(cv, Box::new(MangleType::NonType(v)));
    }
    let base = match body {
        "void" => MangleType::Void,
        "bool" => MangleType::Bool,
        "char" => MangleType::Char,
        "signed char" => MangleType::Schar,
        "unsigned char" => MangleType::Uchar,
        "short" => MangleType::Short,
        "unsigned short" => MangleType::Ushort,
        "int" => MangleType::Int,
        "unsigned" | "unsigned int" => MangleType::Uint,
        "long" | "long int" => MangleType::Long,
        "unsigned long" | "unsigned long int" => MangleType::Ulong,
        "long long" => MangleType::LongLong,
        "unsigned long long" => MangleType::UlongLong,
        "float" => MangleType::Float,
        "double" => MangleType::Double,
        "long double" => MangleType::LongDouble,
        _ => MangleType::Class(body.to_string()),
    };
    MangleType::qualified(cv, Box::new(base))
}

/// 认 `((location_t)0)` / `(int)1` 这类「整数常量外面的类型强转 + 括号」文本,
/// 返回那个整数。只接受纯空白/圆括号包裹、单层 C 风格强转、十进制非负整数 ——
/// 任何更复杂的表达式都返回 None, 交给调用方按类名原样处理 (不猜常量)。
fn parse_parenthesized_int_cast(s: &str) -> Option<i64> {
    let t = s.trim();
    let inner = t.trim_start_matches('(').trim_end_matches(')').trim();
    if inner == t || inner.is_empty() {
        return None;
    }
    if let Some(pos) = inner.find(')') {
        let (cast, value) = inner.split_at(pos + 1);
        let ty = cast.trim_start_matches('(').trim_end_matches(')').trim();
        if ty.is_empty() || ty.contains(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':')) {
            return None;
        }
        let rest = value.trim();
        if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
            return rest.parse::<i64>().ok();
        }
    }
    None
}

/// 剥掉类型拼写开头的 `const` / `volatile`, 返回剩余文本与剥下的 cv。
fn strip_leading_cv(s: &str) -> (CvBits, &str) {
    let mut cv = CvBits::NONE;
    let mut rest = s;
    loop {
        let t = rest.trim_start();
        if let Some(r) = t.strip_prefix("const ") {
            cv = CvBits { is_const: true, is_volatile: cv.is_volatile };
            rest = r;
        } else if let Some(r) = t.strip_prefix("volatile ") {
            cv = CvBits { is_const: cv.is_const, is_volatile: true };
            rest = r;
        } else {
            break;
        }
    }
    (cv, rest)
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
            CppDecl::RawExternC(blk, inner) => {
                CppDecl::RawExternC(blk.clone(), filter_template_decls(inner))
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

/// D603: 合成实例声明按**实例类名**去重（留锚点最早的一条）。
///
/// 请求键是「模板名 + 书写的实参表」，而实例类名是「模板名 + 折叠之后的实参表」：
/// `Sized<3>` 与 `Sized<(int) Outer::O14::oz>` 是两个请求、同一枚类。不去重时两条合成声明
/// 都进声明流，同一个类的成员被登记两遍 —— 实测 `sizeof (Sized<3>)` 从 3 变 6（静默坏布局，
/// [temp.spec]/5 + `D170` 那条「同名 = 值被并成一格」的红线）。定义必须先于所有使用点，
/// 所以保留排序后**第一次**出现的那一条。
fn dedup_instance_decls_by_class(
    items: Vec<(usize, InstPoint, CppDecl)>,
) -> Vec<(usize, InstPoint, CppDecl)> {
    let mut seen: HashSet<String> = HashSet::new();
    items
        .into_iter()
        .filter(|(_, _, d)| match d {
            CppDecl::Class(c) => seen.insert(c.name.clone()),
            _ => true,
        })
        .collect()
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
                    class_deps: pt.class_deps.clone(),
                },
            )),
            _ => None,
        };
        match sink {
            Some((local, child)) => descend.entry(a).or_default().push((local, child, d)),
            None => own.push_back((a, pt, d)),
        }
    }
    // 1b. D(opts-diagnostic): 下沉类实例与留在本层的依赖者之间的先后。
    //
    // `finalize_out` 的「类在前、函数在后」(D250) 只在 `out` 内部成立; 类实例一旦
    // 下沉进命名空间节点, 留在本层的那枚依赖者就会被插到那个命名空间节点**之前**
    // —— 于是它 (的签名/体) 引用到的类在定义点之前就出现,
    // `invalid use of incomplete type '…'`。实测 `gcc/opts-diagnostic.cc`:
    // `parse_enum_value<enum sarif_version>` 的函数实例与 `std::array<…>`/`std::pair<…>`
    // 两个类实例锚点同落在一个 `gcc::diagnostics_output_spec` 命名空间节点上。
    //
    // 修法见下面 1b: 把「顶层实例依赖到的类实例」从下沉桶里挪回本层。
    // 1b. D(opts-diagnostic): 顶层实例依赖的类实例若**下沉**进了某个命名空间节点,
    // 这枚实例必须落在那个节点**之后**。
    //
    // 背景: D250 的「类在前、函数在后」只在 `out` 内部成立; 类实例下沉进命名空间
    // 节点后, 它的定义落在那个节点的**体内末尾**, 而顶层那枚依赖者 (函数实例) 的
    // 定义排在命名空间节点**之前** —— 它 (的签名/体) 引用到的类在定义点之前就出现,
    // `invalid use of incomplete type` ([class.derived]/1)。
    // 形: `gcc/opts-diagnostic.cc` 的 `parse_enum_value<enum sarif_version>` 函数实例
    // 与 `std::array<…>`/`std::pair<…>` 两个类实例锚点同落在一个
    // `gcc::diagnostics_output_spec` 命名空间节点上。
    //
    // 判据用 D246 那条依赖边 ([`InstPoint::class_deps`], 传递闭包): 只有**确实依赖**
    // 某个下沉类实例的实例才让位。无关的实例一律不动 —— 无条件让位会把与该类无关的
    // 调用点甩到定义之前。
    //
    // 让位把实例推到命名空间节点**之后**, 于是它的**声明**也晚于那个节点 ——
    // 「声明可见」这件事对自由函数实例是**硬需求**: 自由函数体是 sema 第 2 遍就地构建的
    // (`gcc::diagnostics_output_spec::parse` 调 `::make_unique<…>`), 那时命名空间
    // 节点还没进门, 节点**之后**才声明的实例根本看不见 ⇒
    // `undeclared identifier: __dcc_tplfn_make_unique_…`。
    //
    // 所以让位的前提是「这枚实例的声明与它的**使用点**同在那个命名空间里」——
    // 这由**实例化点带命名空间链**保证 (见 [`TplResolver::decl`] 的命名空间臂):
    // 实例随使用点一起下沉进那个命名空间, 落在「依赖的类实例之后、使用点之前」。
    let mut class_ns: HashMap<String, usize> = HashMap::new();
    for (i, kids) in &descend {
        for (_, _, d) in kids {
            if let CppDecl::Class(cc) = d {
                class_ns.entry(cc.name.clone()).or_insert(*i);
            }
        }
    }
    for (a, pt, _) in own.iter_mut() {
        if let Some(j) = pt.class_deps.iter().filter_map(|n| class_ns.get(n)).copied().max() {
            if *a <= j {
                *a = j + 1;
            }
        }
    }
    // 抬锚之后 `own` 不再严格有序 (被抬的那枚越过了同锚点的邻居), 稳排回去 ——
    // 同锚点内保持 `finalize_out` 的终序 (类在前、函数在后, D250)。
    own.make_contiguous().sort_by_key(|(a, _, _)| *a);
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

/// D613 [basic.lookup.qual]/1 + [temp.names]/4: 把「**相对书写点**」的两类拼写补全成
/// 注册表与折叠口径认得的登记形态, 就地在 AST 上做一次。
///
/// 为什么写在节点上, 而不是在每个消费点各补一遍 (`D612` 数过的那七处正是反面教材):
/// 「书写点在哪一层」这块事实只有 parser/sema 的当前类知道, 而它的**答案**至少被三侧同时读:
/// 收集器的实例化请求 (`push_ref` 与 `done` 的 `key_for`)、语义层的实例查找
/// (`template_id_class_candidates` / `template_instance_class_symbols_at`)、以及注册表算
/// 身份那唯一的一座 `fold_arg`。三侧各问一遍 = 三份口径 = `D170`「同一个特化两枚实体」
/// 那一族红线。补在节点上, 三侧读的就是同一份文本 —— 这也是 `D611` 站那条
/// 「必须让答案长在节点上」的判断在**这一块事实上**的兑现 (它被 `D610` 推翻的是
/// 「枚量的值长在哪」, 与「名字长在哪」不是同一问)。
///
/// 补两类 (都只在书写点作用域**唯一有归属**时动, 歧义一律原样保留):
///  ① template-id 的**名字** (`Box<4>::got` / `Inner::Box<…>` 里省掉的那一段属主);
///  ② 非类型**实参位**上那枚相对限定符 (`Box<Shadow::v>` 里省掉的那一段作用域) —— 这一支
///    交回的是**值** (`NonType`), 不是补全后的拼写, 理由写在
///    [`crate::cpp::template::TemplateRegistry::const_written_at_scope`] 那一段。
/// 答案只来自注册表那两座新问答
/// ([`crate::cpp::template::TemplateRegistry::member_template_home`] /
/// [`crate::cpp::template::TemplateRegistry::const_written_at_scope`]) —— 本站不新铸第四张表。
///
/// D616: 走查带的是 [`QScope`] 的两个事实, 不再只是包围类 —— 名字补全仍只看包围类
/// (`q_name`), 而**值折叠**要的是书写点的完整词法路径 (命名空间 / 全局那一层也有作用域);
/// 实例体那一趟由身份账 ([`TemplateRegistry::declared_scope_path`]) 回推到主模板声明处。
///
/// 「不动」的口径 (界外按 `D612` 终态行为原样保留):
///  * 名字补全在顶层 / 命名空间里的书写点没有包围类 (值折叠 `D616` 起有路径);
///  * 只写限定拼写时 (`A::Box<4>`) 书写已给出属主段, 问答第一层就命中且与书写同串;
///  * 实参位那一串**本身是个类型名**时 (`Base::Node`) 三问先答「是不是类型」, 是就不动
///    (与 `D595` 的四条不许猜同源)。
///
/// 消费点因此**一个都不必改** (`push_ref` / `done` 的 `key_for` / 语义层那两座查找 /
/// `fold_arg`): 它们读到的是同一份已被补全的文本, 而「答案长在节点上」正意味着
/// 不存在第二条口径 (与 `D612` 那次「补一格就要回头点数七处」相对照)。
pub(crate) fn qualify_relative_spellings(decls: &mut [CppDecl], reg: &TemplateRegistry) {
    let root = QScope { class: None, path: Some(String::new()) };
    for d in decls.iter_mut() {
        q_decl(d, &root, reg);
    }
}

/// D616 [basic.lookup.qual]/1: 一枚**书写点**的两个事实, 各回答一问, 不混用。
///
/// `D613` 起走查只带包围类 (`writer`), 命名空间那一层在文本上没有位置 —— 于是
/// 命名空间 / 全局写下的相对限定符 (`Box<Shadow::v>` 里的 `Shadow::v`) 永远折不出值,
/// 只能留给读取口按**属主链**回退 (`D611`)。属主与书写点同层时那是运气对了;
/// 一旦书写点在别处 (`n::tr<int>::Box<Shadow::v>::got` 写在全局), 读取口就会答出属主
/// 那一层的值 —— 静默错值, 而且不同书写点还会被**并进同一枚实例** ([temp.type]/1 说
/// 值才是身份, 两枚值并成一枚是 `D170` 那条红线)。
///
/// 两个字段:
///  * `class` —— 包围类的书写名 (成员名 / 成员模板查找的起点, 与既有 `writer` 逐字同义);
///  * `path` —— 书写点的**完整词法路径** (`Some("")` = 全局, `Some("n")` = 命名空间,
///    `Some("n::A::Inner")` = 嵌套类体), 折非类型实参时的链起点
///    ([`TemplateRegistry::const_written_at_scope`]); `None` = 这一层**不知道**
///    (实例体查不到声明身份时), 那一支维持既有口径: 只补名字, 不折值。
///
/// `path` 由声明层走查逐层拼出 (类 / 命名空间进入时各加一段), 不是查表猜的 ——
/// 「书写点在哪一层」只有走查自己知道。
struct QScope {
    class: Option<String>,
    path: Option<String>,
}

impl QScope {
    /// 进入一层类体或命名空间: 路径接上一段, 类名换成新的一层。
    ///
    /// D616: 走查的对象本身已是**实例类名** (`__dcc_template_...`, 实例体那一趟) 时,
    /// 它的声明路径已经由 `path` 给出 (身份账里查的), 不再把合成名接上去。
    fn inner_class(&self, name: &str) -> QScope {
        QScope {
            class: Some(name.to_string()),
            path: match &self.path {
                None => None,
                Some(p) if is_instance_class_name(name) => Some(p.clone()),
                Some(p) if p.is_empty() => Some(name.to_string()),
                Some(p) => Some(format!("{}::{}", p, name)),
            },
        }
    }

    /// 进入一层命名空间: 路径接上一段, 类名那一格应当已经是空的 (命名空间不能出现在类体里)。
    fn inner_ns(&self, name: &str) -> QScope {
        QScope {
            class: None,
            path: match &self.path {
                None => None,
                Some(p) if name.is_empty() => Some(p.clone()),
                Some(p) if p.is_empty() => Some(name.to_string()),
                Some(p) => Some(format!("{}::{}", p, name)),
            },
        }
    }

    /// 成员声明自带的 `class` 字段: 类内声明时写作短名 (路径已经在类体那一层),
    /// 类外定义时写作限定名 (`A::f` / `n::A::f`)。两种都不许把路径接重。
    fn member_class(&self, class: &str) -> QScope {
        // 空 `class` = 未记属主的成员声明 (自由函数那一形都是 `FreeFn`), 维持既有口径:
        // 沿用包围类 (旧 `Option::filter(...).or(writer)` 的同一支)。
        if class.is_empty() {
            return QScope { class: self.class.clone(), path: self.path.clone() };
        }
        if self.path.as_deref() == Some(class)
            || self
                .path
                .as_deref()
                .is_some_and(|p| p.ends_with(&format!("::{class}")))
        {
            return QScope { class: Some(class.to_string()), path: self.path.clone() };
        }
        QScope {
            class: Some(class.to_string()),
            path: match &self.path {
                None => None,
                Some(p) if class.contains("::") || p.is_empty() => Some(class.to_string()),
                Some(p) => Some(format!("{}::{}", p, class)),
            },
        }
    }
}

/// 一枚 template-id 的名字按书写点补全 (`writer` = 包围类的书写名)。
///
/// `in_writer_scope` = 这枚名字**是在书写点作用域里查找的** (template-id 的头、基类名、
/// `Box<4>::got` 里的 `Box`), 而不是挂在某个类后面的成员段 (`X<T>::rebind<U>` 的
/// `rebind` 只在 `X<T>` 的类作用域里查) —— 只有前者在链上答不出时才走 D615 那条
/// 「如实落空」。
fn q_name(name: &mut String, writer: Option<&str>, reg: &TemplateRegistry, in_writer_scope: bool) {
    let Some(w) = writer else { return };
    if let Some(hit) = reg.member_template_home(w, name) {
        if hit != *name {
            *name = hit;
        }
        return;
    }
    // D615 [basic.lookup.unqual]/7 + [temp.names]/4: 书写点已知、包围链上答不出归属,
    // 而这枚裸名确实是**某个类**的成员模板 —— 它就是「别人类里的那一枚」, 而不是
    // 「命名空间作用域里那枚写了裸名」。改写成一条**根本不存在的**登记名
    // (`{书写点}::{裸名}`), 让查找如实落空 (g++: `'Box' was not declared in this scope`)。
    //
    // 不加这一条, 名字会带着裸形走到 [`TemplateRegistry::canonical_name`] 的
    // 「声明侧唯一非空前缀 ⇒ 归一」: 那条臂是为**命名空间作用域**的裸名写的
    // (`namespace n` 里的模板在 `n` 内写裸名), 类内书写从不在它的判据里 ——
    // 实测 `w3` 读 4 / g++ 拒 (`Box` 属于无关类 `A`)。命名空间模板 (`n::W` 裸写成
    // `W`) 由 [`TemplateRegistry::bare_name_is_member_template_of_a_class`] 答 `false`
    // 保住, 基类链上的成员由上一条 `member_template_home` 命中, 都走不到这里。
    if in_writer_scope && !is_instance_class_name(w) {
        let bare_member = reg.bare_name_is_member_template_of_a_class(name);
        if bare_member {
            *name = format!("{w}::{name}");
        }
    }
}

/// D(opts-diagnostic) 补: 类体内书写的**成员 typedef 裸名**补成书写点限定名。
///
/// `canvas` 类体里 `array2<cell_t, size_t, coord_t> m_cells` 的 `cell_t` 是
/// `canvas::cell_t` (`typedef styled_unichar cell_t`) 的裸写。收集前不补限定名,
/// 裸 cell_t 会一路进 `array2<cell_t,…>` / `std::vector<cell_t>` 的 key, 铸出
/// 根本不存在的 `__dcc_template_std_vector_cell_t` (`unknown class type: cell_t`)。
///
/// 只在 `writer.path::name` **精确命中** `member_typedefs` 时改写 —— 属主来自书写点
/// 词法路径 (D613 的 `QScope.path` 单一真源), 不是按裸名全表猜 (D612/D613 红线);
/// 已带 `::`/`<`/空格的拼写、形参名 (依赖名)、自指别名一律原样。改写后的限定名由
/// `fold_arg` 既有的 `member_typedefs` 折叠真源折到最终目标, 与源码直接写展开名的
/// 实例铸出同一 key, 不新造第四张表。
fn qualify_member_typedef_leaf(name: &mut String, writer: &QScope, reg: &TemplateRegistry) {
    let Some(path) = writer.path.as_deref() else { return; };
    if name.is_empty()
        || name.contains("::")
        || name.contains('<')
        || name.contains(' ')
        || reg.formal_param_names.contains(name.as_str())
    {
        return;
    }
    let qualified = if path.is_empty() {
        name.clone()
    } else {
        format!("{path}::{name}")
    };
    let Some(target) = reg.member_typedefs.get(qualified.as_str()) else { return; };
    // 自指 / 无信息改写不做 (`typedef X X;` 折过去只是换一种依赖写法)。
    if matches!(target, MangleType::Class(t) if t == name) {
        return;
    }
    *name = qualified;
}

/// 一枚**非类型实参**按书写点补全相对限定符, 然后继续下钻它内层的 template-id。
fn q_arg(ty: &mut MangleType, writer: &QScope, reg: &TemplateRegistry) {
    let folded = match (&*ty, &writer.path) {
        (MangleType::Class(n), Some(path)) => reg.const_written_at_scope(path, n),
        _ => None,
    };
    if let Some(v) = folded {
        // 折成**值**而不是补全后的拼写: 见 [`TemplateRegistry::const_written_at_scope`]
        // 那一段 (拼写补全盖不住「模板属主与书写点不是同一层」那一形)。
        *ty = MangleType::NonType(v);
        return;
    }
    // 模板实参位上的**成员 typedef 裸名** (如 `array2<cell_t,…>`): 只在此精确作用域
    // 命中时补成限定名。不放进 q_type 全局 —— 那里会把实例体内部的裸名也改写,
    // 改变 vec<urlifier_stack_node> 那类实例的 key, 断掉第 1 层已修好的 typedef 拉前链。
    if let MangleType::Class(n) = ty {
        qualify_member_typedef_leaf(n, writer, reg);
    }
    q_type(ty, writer, reg);
}

fn q_args(list: &mut Vec<MangleType>, writer: &QScope, reg: &TemplateRegistry) {
    for a in list.iter_mut() {
        q_arg(a, writer, reg);
    }
}

/// 链尾各段 (`Head<A>::link<B>::member` 里的 `link<B>`)。
///
/// 名字只在**前一段那个类**的作用域里查 ([basic.lookup.qual]/1), 不属于书写点作用域
/// ⇒ D615 的「如实落空」不许落到它头上; 但实参位上的相对限定符**是**书写点的
/// 书写 (`Box<Shadow::v>`), 与头段同一口径折值 (D616)。
fn q_tail(tail: &mut [TplSegment], writer: &QScope, reg: &TemplateRegistry) {
    for l in tail.iter_mut() {
        // 只有**带实参表**的段才是 template-id (`init_cast<Cs>`); 末段是成员名
        // (`type` / `got`) 时实参表为空, 不是名字。
        if !l.args.is_empty() {
            q_name(&mut l.name, writer.class.as_deref(), reg, false);
        }
        q_args(&mut l.args, writer, reg);
    }
}

/// 类型树: template-id 的名字按书写点补全, 层级结构原样下钻。
fn q_type(ty: &mut MangleType, writer: &QScope, reg: &TemplateRegistry) {
    match ty {
        MangleType::Template { name, args } => {
            q_name(name, writer.class.as_deref(), reg, true);
            q_args(args, writer, reg);
        },
        MangleType::TplMember { name, args, tail } => {
            q_name(name, writer.class.as_deref(), reg, true);
            q_args(args, writer, reg);
            q_tail(tail, writer, reg);
        },
        MangleType::Pointer { to, .. } | MangleType::Reference { to, .. } => {
            q_type(to, writer, reg);
        },
        MangleType::RvalueReference { to, .. } => q_type(to, writer, reg),
        MangleType::Array(t, _) | MangleType::Complex(t) => q_type(t, writer, reg),
        // `ArrayDyn` 的边界文本不在本站补全: 依赖边界由 `substitute_type` 从**实参表**
        // 折回来 (而实参表这一侧的补全在 `q_args` 里已经发生), 走不到这里。
        MangleType::ArrayDyn(t, _) => q_type(t, writer, reg),
        MangleType::VariadicPack(p) => q_args(p, writer, reg),
        MangleType::Function { ret, params } => {
            q_type(ret, writer, reg);
            q_args(params, writer, reg);
        },
        MangleType::Qualified { to, .. } => q_type(to, writer, reg),
        _ => {},
    }
}

fn q_body(body: &mut CppBody, writer: &QScope, reg: &TemplateRegistry) {
    for s in body.stmts.iter_mut() {
        q_stmt(s, writer, reg);
    }
}

fn q_stmt(s: &mut CppStmt, writer: &QScope, reg: &TemplateRegistry) {
    match s {
        CppStmt::Expr(e)
        | CppStmt::CoAwait(e)
        | CppStmt::CoYield(e)
        | CppStmt::Throw(Some(e)) => q_expr(e, writer, reg),
        CppStmt::Return(Some(e)) | CppStmt::CoReturn(Some(e)) => q_expr(e, writer, reg),
        CppStmt::If { cond, then, els } | CppStmt::IfConstexpr { cond, then, els } => {
            q_expr(cond, writer, reg);
            q_body(then, writer, reg);
            if let Some(e) = els {
                q_body(e, writer, reg);
            }
        },
        CppStmt::While { cond, body } => {
            q_expr(cond, writer, reg);
            q_body(body, writer, reg);
        },
        CppStmt::DoWhile { body, cond } => {
            q_body(body, writer, reg);
            q_expr(cond, writer, reg);
        },
        CppStmt::For { init, cond, step, body } => {
            if let Some(i) = init {
                q_stmt(i, writer, reg);
            }
            if let Some(c) = cond {
                q_expr(c, writer, reg);
            }
            if let Some(st) = step {
                q_stmt(st, writer, reg);
            }
            q_body(body, writer, reg);
        },
        CppStmt::RangeFor { decl, range_expr, body, .. } => {
            q_stmt(decl, writer, reg);
            q_expr(range_expr, writer, reg);
            q_body(body, writer, reg);
        },
        CppStmt::Block(b) => q_body(b, writer, reg),
        CppStmt::ThisMember(_, inner) | CppStmt::Labeled { stmt: inner, .. } => {
            q_stmt(inner, writer, reg)
        },
        CppStmt::ExternDecl(inner) => q_stmt(inner, writer, reg),
        CppStmt::LocalVar { ty, init, .. } | CppStmt::StaticLocal { ty, init, .. } => {
            q_type(ty, writer, reg);
            if let Some(e) = init {
                q_expr(e, writer, reg);
            }
        },
        CppStmt::LocalVarList { spec, declarators } => {
            q_type(&mut spec.ty, writer, reg);
            for d in declarators.iter_mut() {
                if let Some(p) = d.fn_params.as_mut() {
                    q_args(p, writer, reg);
                }
                if let Some(e) = d.init.as_mut() {
                    q_expr(e, writer, reg);
                }
            }
        },
        CppStmt::Typedef { names } => {
            for (_, ty, _) in names.iter_mut() {
                q_type(ty, writer, reg);
            }
        },
        CppStmt::StructuredBinding { ty, init, .. } => {
            q_type(ty, writer, reg);
            q_expr(init, writer, reg);
        },
        CppStmt::Switch { expr, arms, .. } => {
            q_expr(expr, writer, reg);
            for (case, body) in arms.iter_mut() {
                if let Some(c) = case {
                    q_expr(c, writer, reg);
                }
                q_body(body, writer, reg);
            }
        },
        CppStmt::Try { body, catches } => {
            q_body(body, writer, reg);
            for c in catches.iter_mut() {
                if let Some(t) = c.ty.as_mut() {
                    q_type(t, writer, reg);
                }
                q_body(&mut c.body, writer, reg);
            }
        },
        CppStmt::Decl(d) => q_decl(d, writer, reg),
        _ => {},
    }
}

fn q_expr(e: &mut CppExpr, writer: &QScope, reg: &TemplateRegistry) {
    match e {
        CppExpr::TplStaticAccess { name, args, tail, .. } => {
            q_name(name, writer.class.as_deref(), reg, true);
            q_args(args, writer, reg);
            q_tail(tail, writer, reg);
        },
        CppExpr::TemplateIdent { name, args } => {
            q_name(name, writer.class.as_deref(), reg, true);
            q_args(args, writer, reg);
        },
        CppExpr::Call(callee, args) => {
            q_expr(callee, writer, reg);
            for a in args.iter_mut() {
                q_expr(a, writer, reg);
            }
        },
        CppExpr::New(_, args) => {
            // `new T` 的 `ty` 是类型**文本**; 实参是表达式。文本那一支本站不动 (界外)。
            for a in args.iter_mut() {
                q_expr(a, writer, reg);
            }
        },
        CppExpr::NewArr { count, .. } => q_expr(count, writer, reg),
        CppExpr::PlacementNew { ptr, args, .. } => {
            q_expr(ptr, writer, reg);
            for a in args.iter_mut() {
                q_expr(a, writer, reg);
            }
        },
        CppExpr::InitList(v) | CppExpr::Comma(v) | CppExpr::OpCall { args: v, .. } => {
            for x in v.iter_mut() {
                q_expr(x, writer, reg);
            }
        },
        CppExpr::MultiIndex(base, idx) => {
            q_expr(base, writer, reg);
            for i in idx.iter_mut() {
                q_expr(i, writer, reg);
            }
        },
        CppExpr::TypedInitList { ty, elems } => {
            q_type(ty, writer, reg);
            for x in elems.iter_mut() {
                q_expr(x, writer, reg);
            }
        },
        CppExpr::BinOp(_, l, r) => {
            q_expr(l, writer, reg);
            q_expr(r, writer, reg);
        },
        CppExpr::Ternary { cond, then, els } => {
            q_expr(cond, writer, reg);
            q_expr(then, writer, reg);
            q_expr(els, writer, reg);
        },
        CppExpr::UnaryOp(_, x)
        | CppExpr::Ref(x)
        | CppExpr::AddrOf(x)
        | CppExpr::Noexcept(x)
        | CppExpr::Typeid(x)
        | CppExpr::Delete(x)
        | CppExpr::DeleteArr(x)
        | CppExpr::PackExpansion(x)
        | CppExpr::Member(x, _)
        | CppExpr::PtrMember(x, _)
        | CppExpr::MemberStar(x, _)
        | CppExpr::PtrMemberStar(x, _) => q_expr(x, writer, reg),
        CppExpr::Cast(ty, x) => {
            q_type(ty, writer, reg);
            q_expr(x, writer, reg);
        },
        CppExpr::StaticCast { ty, expr }
        | CppExpr::ConstCast { ty, expr }
        | CppExpr::ReinterpretCast { ty, expr }
        | CppExpr::DynamicCast { ty, expr } => {
            q_type(ty, writer, reg);
            q_expr(expr, writer, reg);
        },
        CppExpr::Sizeof(arg) | CppExpr::Alignof(arg) => q_sizeof(arg, writer, reg),
        CppExpr::PseudoDtor { obj, ty, .. } => {
            q_expr(obj, writer, reg);
            q_type(ty, writer, reg);
        },
        CppExpr::VaArg { ap, ty } => {
            q_expr(ap, writer, reg);
            q_type(ty, writer, reg);
        },
        CppExpr::Offsetof { ty, .. } | CppExpr::TypeTrait { ty, .. } | CppExpr::TypeidType(ty) => {
            q_type(ty, writer, reg)
        },
        CppExpr::Lambda(l) => {
            for (_, ty) in l.params.iter_mut() {
                q_type(ty, writer, reg);
            }
            if let Some(t) = l.ret.as_mut() {
                q_type(t, writer, reg);
            }
            q_body(&mut l.body, writer, reg);
        },
        _ => {},
    }
}

fn q_sizeof(a: &mut crate::cpp::parser::SizeofArg, writer: &QScope, reg: &TemplateRegistry) {
    match a {
        crate::cpp::parser::SizeofArg::Type(t) => q_type(t, writer, reg),
        crate::cpp::parser::SizeofArg::Expr(x) => q_expr(x, writer, reg),
        crate::cpp::parser::SizeofArg::Pack(_) => {},
    }
}

/// 声明层: 唯一新增的事实是**包围类的传递** —— 类体把 `c.name` 交给成员,
/// 类外定义交回它自己那条 `class` 字段 ([basic.lookup.qual]/1 的「书写点那一层」)。
///
/// D616: 同时在 `QScope.path` 里逐层拼出**词法路径** (类与命名空间各加一段) ——
/// 非类型实参的相对限定符要按这一层取值, 命名空间那一层不能丢。
fn q_decl(d: &mut CppDecl, writer: &QScope, reg: &TemplateRegistry) {
    match d {
        CppDecl::Class(c) => {
            for b in c.bases.iter_mut() {
                q_name(&mut b.name, writer.class.as_deref(), reg, true);
                if let Some(args) = b.template_args.as_mut() {
                    q_args(args, writer, reg);
                }
            }
            let inner = writer.inner_class(&c.name);
            for m in c.members.iter_mut() {
                q_decl(m, &inner, reg);
            }
        },
        CppDecl::AnonAggr { members, .. } => {
            let w = writer;
            for m in members.iter_mut() {
                q_decl(m, w, reg);
            }
        },
        CppDecl::MemberFn {
            class,
            ret,
            params,
            param_defaults,
            body,
            ..
        } => {
            let w = writer.member_class(class);
            q_type(ret, &w, reg);
            q_params(params, param_defaults, &w, reg);
            q_body(body, &w, reg);
        },
        CppDecl::Ctor {
            class,
            params,
            param_defaults,
            inits,
            body,
            ..
        } => {
            let w = writer.member_class(class);
            q_params(params, param_defaults, &w, reg);
            for i in inits.iter_mut() {
                if let Some(args) = i.template_args.as_mut() {
                    q_args(args, &w, reg);
                }
                for a in i.args.iter_mut() {
                    q_expr(a, &w, reg);
                }
            }
            q_body(body, &w, reg);
        },
        CppDecl::Dtor { class, body, .. } => {
            let w = writer.member_class(class);
            q_body(body, &w, reg);
        },
        CppDecl::OperatorFn {
            class,
            params,
            body,
            ret,
            ..
        } => {
            let w = writer.member_class(class.as_deref().unwrap_or(""));
            q_type(ret, &w, reg);
            for (_, ty) in params.iter_mut() {
                q_type(ty, &w, reg);
            }
            q_body(body, &w, reg);
        },
        CppDecl::MemberVar { ty, init, .. } => {
            let w = writer;
            q_type(ty, w, reg);
            if let Some(e) = init.as_mut() {
                q_expr(e, w, reg);
            }
            // `BitWidth` 只存 `Const(u32)` / `NonConstant(String)`, 没有可下钻的节点 ⇒ 界外。
        },
        CppDecl::FreeFn {
            ret,
            params,
            param_defaults,
            body,
            trailing_ret_type,
            ..
        } => {
            q_type(ret, writer, reg);
            if let Some(t) = trailing_ret_type.as_mut() {
                q_type(t, writer, reg);
            }
            q_params(params, param_defaults, writer, reg);
            q_body(body, writer, reg);
        },
        CppDecl::GlobalVar { ty, init, .. } => {
            q_type(ty, writer, reg);
            if let Some(e) = init.as_mut() {
                q_expr(e, writer, reg);
            }
        },
        CppDecl::Typedef { target, .. } => q_type(target, writer, reg),
        CppDecl::StaticAssert { condition, .. } => q_expr(condition, writer, reg),
        CppDecl::Template { decl, params, .. } => {
            q_template_args(params, writer, reg);
            q_decl(decl, writer, reg);
        },
        CppDecl::PartialSpec { decl, params, .. } => {
            q_template_args(params, writer, reg);
            q_decl(decl, writer, reg);
        },
        CppDecl::FullSpec { class, specific_args, .. } => {
            q_name(&mut class.name, writer.class.as_deref(), reg, true);
            q_args(specific_args, writer, reg);
            let inner = writer.inner_class(&class.name);
            for m in class.members.iter_mut() {
                q_decl(m, &inner, reg);
            }
        },
        CppDecl::Namespace { name, body } | CppDecl::InlineNamespace { name, body } => {
            // D616: 命名空间是一层**真的词法作用域** (`path` 接上一段, 类名那一格清空) ——
            // 相对限定符与未限定名在命名空间体内的归属都由这一层决定。
            let inner = writer.inner_ns(name.as_deref().unwrap_or(""));
            for x in body.iter_mut() {
                q_decl(x, &inner, reg);
            }
        },
        CppDecl::ExportBlock(body) => {
            for x in body.iter_mut() {
                q_decl(x, writer, reg);
            }
        },
        CppDecl::RawExternC(_, body) => {
            for x in body.iter_mut() {
                q_decl(x, writer, reg);
            }
        },
        _ => {},
    }
}

fn q_params(
    params: &mut Vec<(String, MangleType)>,
    defaults: &mut Vec<crate::cpp::parser::ParamDefault>,
    writer: &QScope,
    reg: &TemplateRegistry,
) {
    for (_, ty) in params.iter_mut() {
        q_type(ty, writer, reg);
    }
    for d in defaults.iter_mut() {
        if let Some(e) = d.raw.as_mut() {
            q_expr(e, writer, reg);
        }
    }
}

fn q_template_args(
    args: &mut crate::cpp::parser::TemplateArgs,
    writer: &QScope,
    reg: &TemplateRegistry,
) {
    // 形参表里的**默认实参**是书写点仍在**外层**的那一份 (`template <int N = Shadow::v>`),
    // 本站按外层传下去: 那一枚默认值的归属由声明所在的作用域决定, 不由模板体决定。
    for p in args.params.iter_mut() {
        if let Some(t) = p.default.as_mut() {
            q_type(t, writer, reg);
        }
        if let Some(t) = p.non_type.as_mut() {
            q_type(t, writer, reg);
        }
    }
    for d in args.fn_param_defaults.iter_mut() {
        if let Some(e) = d.raw.as_mut() {
            q_expr(e, writer, reg);
        }
        if let Some(e) = d.leaf.as_mut() {
            q_expr(e, writer, reg);
        }
    }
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
    // D613: 注册表此刻已经知道每条成员模板的**登记名**与每枚具名枚的**作用域键**,
    // 而实例化请求马上就要按名字算身份 —— 相对书写点的那一段必须在这一步之前补到
    // 节点上, 收集器 / 语义层 / `fold_arg` 三侧才读得到同一份文本 (见
    // [`qualify_relative_spellings`] 的口径)。
    let mut qualified_decls = decls.to_vec();
    qualify_relative_spellings(&mut qualified_decls, &reg);
    let decls: &[CppDecl] = &qualified_decls;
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
    // D603: **同一个特化只许一枚实体** ([temp.spec]/5, 与 D170 那条「同名 = 值被并成一格」
    // 同一条红线)。请求键是「模板名 + **书写的实参表**」, 而实例类名是「模板名 +
    // **折叠之后的实参表**」: `Sized<3>` 与 `Sized<(int) Outer::O14::oz>` 是两个请求、
    // 同一枚类。两条合成声明都进了声明流 ⇒ 同一个类的成员被登记两遍 (实测
    // `sizeof (Sized<3>)` 从 3 变 6 —— 静默坏布局, 比错值更坏)。按**实例类名**去重,
    // 留锚点最早的那一条 (定义必须先于所有使用点)。
    inst = dedup_instance_decls_by_class(inst);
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
    // A2: 编译期常量名字 -> 值映射 (枚举常量 + 类内 static const), 供 native 后端
    // 把静态初值里的具名常量 (`_3DNOW` 等) 折成链接期整数。必须在 `into_hir` 前取。
    let const_value_map = sema.const_value_name_map();
    let hir: HirTranslationUnit = sema.into_hir();

    // Step 3: lower HIR -> SSA
    let mut lowerer = IrLowerer::new(&hir, &symbols);
    for (cid, abi) in &abi_map {
        lowerer.register_abi(*cid, abi.clone());
    }
    lowerer.lower()?;
    let output: LowerIrOutput = lowerer.finish();

    // Step 4 + 5: SSA 函数 + struct 定义 -> ast::Program
    let prog = build_program(&output, &abi_map, &hir, &symbols, &global_inits, &const_value_map)?;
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

    // D492: 枚举的底层整数必须先于任何字段布局登记 —— `type_size_align` 的
    // `Enum` 分支只从这张表取宽度。枚举符号的 `ty` 就是底层类型
    // ([`Sema::enum_underlying_ty`] 是那一问的唯一真源, 前向遍与正式遍都会写它)。
    for sym in symbols {
        if matches!(sym.kind, CxxSymbolKind::Enum) {
            calc.register_enum_underlying(
                ClassId::from(sym.id),
                Sema::enum_underlying_ty(sym),
            );
        }
    }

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
            // D578 [class.virtual]/10: 「声明处写了 `= 0`」由符号表带到布局层,
            // 布局层据此把槽位换成 `__cxa_pure_virtual`。
            sym.is_pure_virtual,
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
    const_value_map: &HashMap<String, i128>,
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
    // A2: 已折成链接期常量的全局对象名 -> 折叠后的初值表达式。处理 `static_objects`
    // 时按源码顺序累积: 后面引用前面已折出的全局常量 (如 `PTA_ALDERLAKE = PTA_A |
    // PTA_B`) 时即可就地查到其 `InitList` 值, 实现「全局常量之间的常量表达式互引」。
    let mut folded_globals: HashMap<String, ast::Expr> = HashMap::new();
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
        // D190: 「声明而非定义」= 声明写了 `extern` 且**本 TU 没有它的初值**。
        let is_decl_only = so.is_extern_decl && raw_init.is_none();
        let init = match raw_init {
            Some(e) => {
                let folded = cpp_static_initializer(
                    e,
                    &so.ty,
                    symbols,
                    &layout,
                    const_value_map,
                    &mut folded_globals,
                    &obj_inits,
                );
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
        // A2: 已成功折成链接期常量的全局, 记进 `folded_globals`, 供后续全局引用它时
        // 就地查表 (如 `PTA_ALDERLAKE = PTA_A | PTA_B`)。`so.name` 即链接名, 与
        // `Ident` 引用的名字坐标一致, 故以它为键。
        if let Some(f) = &init {
            folded_globals.insert(so.name.clone(), f.clone());
        }
        // D190 的历史注脚 (第一次只翻定义侧为什么不够): 把绑定交给
        // `CxxSymbol::linkage` 而**不**同时把 `extern` 声明发成 `is_extern`，引用侧
        // 就会在 C 后端替引用者凭空分配一份本地 .bss，同一个变量在一个程序里出现
        // 「定义侧 D + 引用侧另一份定义」⇒ 装载期 abort (实测
        // `cpp_abi_gcc_cross_check` 全部夹具 dcc=-3)。声明与定义两侧一起翻才成立:
        // 声明 ⇒ `is_extern` + 引用落 `U` —— `codegen.rs` 里
        // `is_extern && init.is_none()` 那一支已经把 `globals_raw` 登成
        // `SHN_UNDEF`，引用因此不会再懒分配成本地存储。
        prog.decls.push(ast::Decl::Var(ast::VarDecl {
            name: ast::Ident {
                name: so.name.clone(),
                span: dummy_span(),
            },
            ty: so.ty.clone(),
            init,
            // D190 [basic.def]/2 + [basic.link]: 对象侧的「绑定」与「声明 vs 定义」
            // 过去两条都没带 —— 每个命名作用域对象都被发成 `is_static: true,
            // is_extern: false`，即「本 TU 私有的零初始化定义」。后果两条都是静默的:
            // 另一个 TU 里的 `int g = 5;` 永远接不上 (本 TU 读自己那份 0)，而 glibc
            // `<stdio.h>`:154 的 `extern FILE *stdout;` 变成一份 NULL 的本地 .bss，
            // 于是 `fprintf(stderr, ...)` 拿到 NULL 当场段错误。
            // 「本 TU 有没有初值」的真源是 `obj_inits` (= `global_var_inits`)，
            // 因此声明与定义的书写次序不影响结论。
            span: dummy_span(),
            is_extern: is_decl_only,
            is_static: !is_decl_only && so.is_internal_linkage,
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
        .and_then(|s| cxx_ty_to_ast_ty(&s.ty, abi_map, symbols))
}

/// CxxType -> ast::Type 的最小子集映射 (与 lower_ir::lower_type 保持一致).
/// 失败时返回 None, 让 fallback 兜底.
///
/// class 字段类型必须借助已算好的布局表 (`abi_map`) 才能降级成 `ast::Type::Struct`,
/// 否则 `lower_type` 会因查不到 ABI 而失败, 字段被静默退化成 `Int`。
fn cxx_ty_to_ast_ty(
    ty: &CxxType,
    abi_map: &HashMap<ClassId, ClassAbi>,
    symbols: &[CxxSymbol],
) -> Option<ast::Type> {
    // 复用 lower_ir 的 lower_type: 构造一个临时 lowerer 并注册全部类布局。
    // D492: 符号表必须是真的 —— `lower_type(Enum)` 要按枚举符号的底层类型定宽;
    // 空表会把 1 字节枚举的字段发成 4 字节。
    let hir = HirTranslationUnit::default();
    let mut lowerer = IrLowerer::new(&hir, symbols);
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
            home: None,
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

    /// D358: `alignof(T)` 的**对齐**版本 —— 与 [`Self::cxx_ty_size`] 同一条闸门
    /// (不完整数组没有对齐可问，[expr.alignof]/1 同样要求完整类型)，数字来自布局层
    /// [`IrLowerer::align_of_cxx_type`]，不在这里立第二张宽度表。
    fn cxx_ty_align(&self, ty: &CxxType) -> Option<i128> {
        if cxx_ty_has_unknown_bound(ty) {
            return None;
        }
        self.lowerer.align_of_cxx_type(ty).ok().map(i128::from)
    }

    /// D358: `alignof (type-id)` 的链接期形态，与 [`Self::size_of_mangle`] 逐条同形:
    /// 结构用 parse 期同一张表，`_ => None` 那一格交给布局层。
    fn align_of_mangle(&self, ty: &MangleType) -> Option<i128> {
        if !crate::cpp::parser::CppParser::array_bounds_known(ty) {
            return None;
        }
        crate::cpp::cpp_const_eval::alignof_mangle_type_with(ty, &mut |t2| {
            self.class_ty_of_mangle(t2).and_then(|c| self.cxx_ty_align(&c))
        })
    }

    /// D358: `alignof_value` 与 [`Self::sizeof_value`] 同一分派，只是问对齐。
    fn alignof_value(&self, arg: &crate::cpp::parser::SizeofArg) -> Option<i128> {
        use crate::cpp::parser::SizeofArg as S;
        match arg {
            S::Type(t) => self.align_of_mangle(t),
            S::Expr(e) => self.cxx_ty_align(&self.expr_cxx_ty(e)?),
            S::Pack(_) => None,
        }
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
fn const_init_int(
    e: &CppExpr,
    symbols: &[CxxSymbol],
    layout: &StaticInitLayout,
    const_value_map: &HashMap<String, i128>,
) -> Option<i128> {
    match e {
        CppExpr::IntLit(v) => Some(*v as i128),
        // A2: 具名编译期常量 (`enum` 枚举常量 `_3DNOW`、类内 `static const` 成员)
        // 折成链接期整数。`const_value_map` 是 sema 侧 `const_value_name_map` 给出的
        // 名字 -> 值映射。注意: 只有枚举/常量符号进这张表, 函数名/数组名不会误命中。
        CppExpr::Ident(name) => const_value_map.get(name).copied(),
        // D192: `sizeof(S) - 1` / `(unsigned long)sizeof(S) << 3` 这类**算术里**
        // 的 sizeof: 折叠能力必须与顶层初值一致, 否则同一个形状在 `InitList` 的
        // 一项里能折、嵌进 `BinOp` 就判「不可表示」(两个语境能力不一致是本族的
        // 典型形状)。
        CppExpr::Sizeof(arg) => layout.sizeof_value(arg),
        // D358: 同一个理由 —— 折叠能力必须与顶层初值一致, 否则 `alignof` 嵌进 `BinOp`
        // 就判「不可表示」。
        CppExpr::Alignof(arg) => layout.alignof_value(arg),
        CppExpr::Offsetof { ty, member } => layout.offset_of(ty, member),
        CppExpr::Cast(_, inner) | CppExpr::StaticCast { expr: inner, .. } => {
            const_init_int(inner, symbols, layout, const_value_map)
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
                    return const_init_int(&args[0], symbols, layout, const_value_map);
                }
            }
            None
        },
        CppExpr::UnaryOp(crate::cpp::parser::UnaryOpKind::Neg, inner) => {
            Some(-const_init_int(inner, symbols, layout, const_value_map)?)
        },
        // G(options): 标量按位取反 `~x` (`flag_sanitize_recover` 初值里的
        // `(A) & ~(B|C)`). 与 `Neg` 同构 —— 内层折成 i128 后取位补 `!`. 这是 C 整型
        // 常量表达式的合法形态, 必须能链接期折叠, 否则
        // `const struct gcc_options global_options_init = { ..., ~(…), ... }` 整条被判
        // 「不可链接期表示」(E0500). 语义与 parser 折叠器 (`UnaryOpKind::Not => !v`) 一致.
        CppExpr::UnaryOp(crate::cpp::parser::UnaryOpKind::Not, inner) => {
            Some(!const_init_int(inner, symbols, layout, const_value_map)?)
        },
        CppExpr::BinOp(op, l, r) => {
            let lv = const_init_int(l, symbols, layout, const_value_map)?;
            let rv = const_init_int(r, symbols, layout, const_value_map)?;
            apply_const_binop(*op, lv, rv)
        },
        _ => None,
    }
}

/// 对两个链接期整型常量施加算术/位运算。移位量限 [0,128)。比较/逻辑运算符折成
/// 0/1 (仅用于三元选支或 `bool` 初值, 不写进数据段)。赋值/下标仍返回 `None`。
/// 用 wrapping 语义避免常量溢出 panic。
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
        // A2: 比较/逻辑运算符也折价成 0/1。这些结果**只**用于三元式选支
        // (`if v != 0 { then } else { els }`) 或作为 `bool` 初值, 不会作为整数常量
        // 写进数据段, 故折成 0/1 是安全的 (此前一律返回 `None`, 导致 `a < 64 ?
        // ctor(...) : ctor(...)` 这类 GCC 位掩码全局初值整支折不出)。
        B::EqEq => (l == r) as i128,
        B::Ne => (l != r) as i128,
        B::Lt => (l < r) as i128,
        B::Gt => (l > r) as i128,
        B::Le => (l <= r) as i128,
        B::Ge => (l >= r) as i128,
        B::LAnd => ((l != 0) && (r != 0)) as i128,
        B::LOr => ((l != 0) || (r != 0)) as i128,
        _ => return None,
    })
}

/// M54: 把一条全局变量的 C++ 初始化式转成 C 后端可接受的**静态初始化器**。
///
/// 只覆盖**链接期可表示**的常量形态：整/浮点/字符串字面量、`&具名全局对象`、
/// `&arr[k]` / `arr + k`、数组名到指针的衰减、大括号聚合初值（数组/结构体逐元素
/// 递归）。parser 已把 constexpr 函数调用等常量表达式折成字面量，因此这里不再做
/// 求值 —— 折不成的形态一律返回 `None`，调用方保持零初始化（不猜值）。
/// 实参皆为链接期常量的类构造器调用（如 `wide_int_bitmask(a, b)`）也在此折成
/// 聚合初值（`InitList`）—— 这类初值本质是常数，落进 `.data`/`.rodata` 即可，
/// 无需 `.init_array`。真正运行期才能确定的动态初始化仍属未建模项（调用方报错）。
/// [`cpp_static_initializer`] 的 `bool` 目标半边：把初值折成 0/1。
///
/// 借用同一条折叠规则求值（目标类型换成 `Double` 只是为了让「形状」而不是宽度
/// 决定结果 —— 布尔只关心零/非零），因此这里不立第二份初值语义。
fn static_bool_truth(
    e: &CppExpr,
    symbols: &[CxxSymbol],
    layout: &StaticInitLayout,
    const_value_map: &HashMap<String, i128>,
    folded_globals: &mut HashMap<String, ast::Expr>,
    obj_inits: &HashMap<String, &CppExpr>,
) -> Option<i128> {
    let folded = cpp_static_initializer(
        e,
        &ast::Type::Double,
        symbols,
        layout,
        const_value_map,
        folded_globals,
        obj_inits,
    )?;
    match folded {
        ast::Expr::Int { v, .. } => Some((v != 0) as i128),
        ast::Expr::Float { c, .. } => {
            // `-0.0 == 0.0` 为真 (→ 0)，NaN 为假 (→ 1) —— 正是 [conv.bool]/1。
            let nonzero = match c {
                crate::ast::FloatConst::F32(f) => f as f64 != 0.0,
                crate::ast::FloatConst::F64(f) => f != 0.0,
                // 80 位自己判零: 超出 double 范围的非零值 (`1e-400L`) 不该被降级成 0。
                crate::ast::FloatConst::LongDouble(x) => !crate::float80::is_zero(&x),
                // `_Float128` 是 16 字节位模式：全零才是 +0/-0。
                crate::ast::FloatConst::Float128(x) => x.iter().any(|&b| b != 0),
            };
            Some(nonzero as i128)
        },
        _ => None,
    }
}

fn cpp_static_initializer(
    e: &CppExpr,
    ty: &ast::Type,
    symbols: &[CxxSymbol],
    layout: &StaticInitLayout,
    const_value_map: &HashMap<String, i128>,
    folded_globals: &mut HashMap<String, ast::Expr>,
    obj_inits: &HashMap<String, &CppExpr>,
) -> Option<ast::Expr> {
    let span = dummy_span();
    // [conv.bool]/1 的**链接期**半边：静态存储的 `bool` 对象，初值是常量时按
    // 「不等于零」折成 0/1。过去这里把 `3.5` 原样交给后端，于是
    // `bool gb = 3.5;` 的数据段里躺的是截断值 3（实测），与 `(bool)3.5` 同一个失效点。
    // 折不出常量（依赖运行期的初值）就不动，交回下面的原路径。
    if matches!(ty, ast::Type::Bool) {
        if let Some(t) = static_bool_truth(e, symbols, layout, const_value_map, folded_globals, obj_inits) {
            return Some(ast::Expr::Int {
                v: t,
                span,
                ty: ty.clone(),
            });
        }
    }
    match e {
        CppExpr::IntLit(v) => Some(ast::Expr::Int {
            v: *v as i128,
            span,
            ty: ty.clone(),
        }),
        // D487/D491: `nullptr` 的静态存储表示就是空指针（全零），与 `0` 在数据段
        // 同形。修前这一形落到「不可链接期表示」的响亮拒绝 —— `static char *const
        // gq = nullptr;` 是合法且**常量**的初始化，拒绝它的是写端不认识这个节点。
        CppExpr::NullPtr => Some(ast::Expr::Int {
            v: 0,
            span,
            ty: ty.clone(),
        }),
        // D490/D491: 常量条件的三元式在数据段只折**取用**那一支 —— 与 sema 折叠
        // 同一条规则（判据与公共类型已在声明圈问过，这里只求值）。条件折不出常量
        // ⇒ 真动态初始化，交回 `None` 让调用方响亮拒绝，绝不猜一支。
        CppExpr::Ternary { cond, then, els } => {
            let v = const_init_int(cond, symbols, layout, const_value_map)?;
            cpp_static_initializer(if v != 0 { then } else { els }, ty, symbols, layout, const_value_map, folded_globals, obj_inits)
        },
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
        // D358: 与 `sizeof` 同一条链接期折叠（同一张布局表，只换问的那一位）。
        CppExpr::Alignof(arg) => Some(ast::Expr::Int {
            v: layout.alignof_value(arg)?,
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
        // 相邻字符串字面量拼接 (`const char *s = "a" "b";`) 与单个字面量同义;
        // D65/D66 的带前缀字面量 (`L"" / u"" / U""`) 走同一发射器, 差别只在编码。
        e if crate::cpp::parser::string_lit_parts(e).is_some() => {
            let lex = crate::cpp::parser::string_lit_parts(e).unwrap();
            Some(string_literal_init_expr(&lex))
        },
        CppExpr::InitList(items) | CppExpr::TypedInitList { elems: items, .. } => {
            let mut inits = Vec::with_capacity(items.len());
            for (i, it) in items.iter().enumerate() {
                let elem_ty = aggregate_element_ty(ty, i).unwrap_or(ast::Type::Int);
                inits.push(ast::InitItem::Expr(cpp_static_initializer(it, &elem_ty, symbols, layout, const_value_map, folded_globals, obj_inits)?));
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
            cpp_static_initializer(inner, ty, symbols, layout, const_value_map, folded_globals, obj_inits)
        },
        // [expr.type.conv]/2 函数式 cast 的静态初值形态: 剥掉 cast 后
        // 折 inner。callee 必须是一个**到非-class 型**的 TypeAlias
        // (`typedef uint64_t location_t;` 等), 且只有一个实参。
        // libcpp 里 `location_t LINE_MAP_MAX_LOCATION_WITH_PACKED_RANGES
        // = location_t(1342177280)<<31;` 卡在此形态。
        // class 名不折 (临时量构造需运行期), 函数名不折 (真动态初始化)。
        //
        // A2: 普通 `Call(ctor, args)` 还有第二种语义 —— 构造函数调用
        // (`wide_int_bitmask(a, b)`) 作为静态初值。当目标类型是聚合体
        // (`struct`/`union`) 且**字段数 == 实参数**时, 各实参按声明顺序折成对应
        // 字段的初值, 得到常量聚合初值 (`InitList`)。这类初值本质是常数 (实参都是
        // 链接期常量, 如 `PTA_3DNOW` 的 `_3DNOW < 64 ? wide_int_bitmask(0, 1<<_3DNOW)
        // : wide_int_bitmask(1<<(_3DNOW-64), 0)`), 折成 `InitList` 后落进
        // `.data`/`.rodata`, 不需要运行期构造 —— 解锁 GCC 多个 driver TU 的全局对象。
        // 仅当字段数 == 实参数才开 (按声明序逐位对应), 否则落回 `None` 如实报错
        // (绝不猜字段序 / 绝不静默零初始化)。
        CppExpr::Call(callee, args) => {
            if let CppExpr::Ident(name) = callee.as_ref() {
                // 单实参 + 非 class 标量别名 => 函数式 cast, 剥掉后折内层。
                let scalar_alias = args.len() == 1
                    && symbols.iter().any(|s| {
                        s.name == *name
                            && matches!(s.kind, CxxSymbolKind::TypeAlias)
                            && !matches!(s.ty, CxxType::Class(_))
                    });
                // [dcl.init]/7: `T()` (空实参的函数式 cast) 对算术/枚举/指针类型是
                // **值初始化**, 结果就是零。`gcc/tree.h:7009` 的
                // `constexpr opt_code no_warning = opt_code ();` 正是这一形 ——
                // `opt_code` 是 enum, 初值折不出来就整份 TU 报
                // "static initializer that is not representable at link time"
                // (实测 spellcheck.cc)。类类型的 `T()` 是默认构造, 不归这一格
                // (下面的聚合臂与硬拒各自负责)。
                let value_init_ty = args.is_empty()
                    && !matches!(ty, ast::Type::Struct(..) | ast::Type::Union(..))
                    && symbols.iter().any(|s| {
                        s.name == *name
                            && matches!(s.kind, CxxSymbolKind::TypeAlias | CxxSymbolKind::Enum)
                    });
                if value_init_ty {
                    return Some(ast::Expr::Int {
                        v: 0,
                        span,
                        ty: ty.clone(),
                    });
                }
                if scalar_alias {
                    return cpp_static_initializer(&args[0], ty, symbols, layout, const_value_map, folded_globals, obj_inits);
                }
                // 聚合构造函数调用 => 按字段序折成 InitList。
                if let ast::Type::Struct(_, fields, _, _) | ast::Type::Union(_, fields, _, _) = ty {
                    if fields.len() == args.len() && !fields.is_empty() {
                        let mut inits = Vec::with_capacity(args.len());
                        let mut ok = true;
                        for (i, arg) in args.iter().enumerate() {
                            match cpp_static_initializer(
                                arg,
                                &fields[i].ty,
                                symbols,
                                layout,
                                const_value_map,
                                folded_globals,
                                obj_inits,
                            ) {
                                Some(e) => inits.push(ast::InitItem::Expr(e)),
                                None => {
                                    ok = false;
                                    break;
                                },
                            }
                        }
                        if ok {
                            return Some(ast::Expr::InitList {
                                inits,
                                span,
                                ty: ty.clone(),
                            });
                        }
                    }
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
        // A2: 聚合类型 (`wide_int_bitmask` 等) 上的按位运算 (`PTA_A | PTA_B`) —— 两操作数
        // 都是同构的 `InitList` 常量, 逐字段 (`low`/`high`) 做按位 `Or/And/Xor` 后拼回
        // `InitList`。这类全局常量互引 (`PTA_ALDERLAKE = PTA_A | PTA_B | …`) 本质是常数,
        // 落进 `.rodata` 即可; 仅当两操作数都能折成 `InitList` 且字段数一致时才开,
        // 否则落回 `None` 如实报错 (绝不猜字段序 / 绝不静默零初始化)。
        CppExpr::BinOp(op, l, r)
            if matches!(ty, ast::Type::Struct(_, _, _, _) | ast::Type::Union(_, _, _, _))
                && matches!(
                    *op,
                    crate::cpp::parser::BinOpKind::Or
                        | crate::cpp::parser::BinOpKind::And
                        | crate::cpp::parser::BinOpKind::Xor
                ) =>
        {
            let lf = cpp_static_initializer(l, ty, symbols, layout, const_value_map, folded_globals, obj_inits)?;
            let rf = cpp_static_initializer(r, ty, symbols, layout, const_value_map, folded_globals, obj_inits)?;
            if let (
                ast::Expr::InitList { inits: li, .. },
                ast::Expr::InitList { inits: ri, .. },
            ) = (&lf, &rf)
            {
                if li.len() == ri.len() {
                    let mut inits = Vec::with_capacity(li.len());
                    let mut ok = true;
                    for (a, b) in li.iter().zip(ri.iter()) {
                        if let (
                            ast::InitItem::Expr(ast::Expr::Int { v: x, ty: aty, .. }),
                            ast::InitItem::Expr(ast::Expr::Int { v: y, .. }),
                        ) = (a, b)
                        {
                            inits.push(ast::InitItem::Expr(ast::Expr::Int {
                                v: apply_const_binop(*op, *x, *y)?,
                                span: span.clone(),
                                ty: aty.clone(),
                            }));
                        } else {
                            ok = false;
                            break;
                        }
                    }
                    if ok {
                        return Some(ast::Expr::InitList {
                            inits,
                            span,
                            ty: ty.clone(),
                        });
                    }
                }
            }
            None
        },
        // D(opts): 标量整型上的常量二元运算 (`1U << 18`、`CL_A | CL_B`、位掩码算术)。
        // 必须放在「struct 按位 BinOp」臂 (13610) **之后**且带**整型类型守卫**: struct 上的
        // `PTA_A | PTA_B` 仍由既有臂按字段折 (依赖 `folded_globals` 里的 `InitList`, 不依赖
        // `const_value_map` 里的具名常量值); 本臂只接管**标量整型**的 `BinOp` (`opts.cc` 的
        // `specifics[]` 里 `{ "optimizers", 1U << 18 }` 这一格), 两侧经 `const_init_int` 折成
        // 整数后求值。守卫是为了**绝不抢** struct 臂 / 指针算术 (`arr + k`) 分支 —— 它们的
        // `ty` 不是标量整型, 守卫判否后自然落到对应臂; 否则会重复匹配, 让 PTA 这类全局互引被
        // 本臂误用 `const_init_int` (`wide_int_bitmask` 具名常量不在 `const_value_map`) 折成 None。
        CppExpr::BinOp(op, l, r)
            if matches!(
                ty,
                ast::Type::Bool
                    | ast::Type::Char
                    | ast::Type::SChar
                    | ast::Type::UChar
                    | ast::Type::Char8
                    | ast::Type::Char16
                    | ast::Type::Char32
                    | ast::Type::Short
                    | ast::Type::UShort
                    | ast::Type::Int
                    | ast::Type::UInt
                    | ast::Type::Long
                    | ast::Type::ULong
                    | ast::Type::LongLong
                    | ast::Type::ULongLong
                    | ast::Type::Int128
                    | ast::Type::UInt128
                    | ast::Type::Enum(_, _, _)
            ) =>
        {
            let lv = const_init_int(l, symbols, layout, const_value_map)?;
            let rv = const_init_int(r, symbols, layout, const_value_map)?;
            let v = apply_const_binop(*op, lv, rv)?;
            Some(ast::Expr::Int {
                v,
                span,
                ty: ty.clone(),
            })
        },
        // A2: 聚合类型 (`wide_int_bitmask` 等) 上的按位取反 (`~x`) —— 逐字段逐位取反
        // (`~low`, `~high`)。`PTA_PANTHERLAKE = PTA_A & ~(PTA_KL | PTA_WIDEKL)` 这类
        // 全局常量互引本质是常数, 落进 `.rodata` 即可; 仅当内层能折成 `InitList` 时才开。
        CppExpr::UnaryOp(crate::cpp::parser::UnaryOpKind::Not, inner)
            if matches!(ty, ast::Type::Struct(_, _, _, _) | ast::Type::Union(_, _, _, _)) =>
        {
            let f = cpp_static_initializer(inner, ty, symbols, layout, const_value_map, folded_globals, obj_inits)?;
            if let ast::Expr::InitList { inits: li, .. } = &f {
                let mut inits = Vec::with_capacity(li.len());
                let mut ok = true;
                for a in li.iter() {
                    if let ast::InitItem::Expr(ast::Expr::Int { v: x, ty: aty, .. }) = a {
                        inits.push(ast::InitItem::Expr(ast::Expr::Int {
                            v: !*x,
                            span: span.clone(),
                            ty: aty.clone(),
                        }));
                    } else {
                        ok = false;
                        break;
                    }
                }
                if ok {
                    return Some(ast::Expr::InitList {
                        inits,
                        span,
                        ty: ty.clone(),
                    });
                }
            }
            None
        },
        // G(options): 顶层标量按位取反 `~x` (`~(long)(1ULL << 63)` 这类位掩码,
        // `global_options_init` 的 field#386 即此形态). 此前只有上面的 struct/union 臂,
        // 顶层标量 `~` 落空 → 整条全局对象被判「不可链接期表示」(E0500). 内层经
        // `const_init_int` 折成整数后取位补 `!` (`const_init_int` 对 `~` 的语义同此),
        // 结果作 `ast::Expr::Int` 链接期常量初值. 守卫与标量 BinOp 臂一致, 绝不抢
        // struct/union 臂 / 指针算术分支.
        CppExpr::UnaryOp(crate::cpp::parser::UnaryOpKind::Not, inner)
            if matches!(
                ty,
                ast::Type::Bool
                    | ast::Type::Char
                    | ast::Type::SChar
                    | ast::Type::UChar
                    | ast::Type::Char8
                    | ast::Type::Char16
                    | ast::Type::Char32
                    | ast::Type::Short
                    | ast::Type::UShort
                    | ast::Type::Int
                    | ast::Type::UInt
                    | ast::Type::Long
                    | ast::Type::ULong
                    | ast::Type::LongLong
                    | ast::Type::ULongLong
                    | ast::Type::Int128
                    | ast::Type::UInt128
                    | ast::Type::Enum(_, _, _)
            ) =>
        {
            let v = const_init_int(inner, symbols, layout, const_value_map)?;
            Some(ast::Expr::Int {
                v: !v,
                span,
                ty: ty.clone(),
            })
        },
        CppExpr::BinOp(op, l, r) if !matches!(*op, crate::cpp::parser::BinOpKind::Add) => {
            let lv = const_init_int(l, symbols, layout, const_value_map)?;
            let rv = const_init_int(r, symbols, layout, const_value_map)?;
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
            // A2: 具名编译期常量 (`enum` 枚举常量 `_3DNOW`、类内 `static const` 成员)
            // 作为静态初值的「值」侧: 直接折成整型常量。函数名/数组名不会进
            // `const_value_map`, 故不会与之争用, 仍走下面的取址/函数地址路径。
            if let Some(v) = const_value_map.get(name) {
                return Some(ast::Expr::Int {
                    v: *v,
                    span,
                    ty: ty.clone(),
                });
            }
            // A2: 引用**另一个全局对象** (如 `PTA_ALDERLAKE = PTA_A | PTA_B` 里的
            // `PTA_A`, 或前向引用 `PTA_PANTHERLAKE` 引的更晚定义的 `PTA_*`)：
            // 1) 已折出 → 直接复用其 `InitList`；
            // 2) 尚未折出但本 TU 有它的初值 (`obj_inits`) → 当场按当前 `ty` 递归折一次,
            //    结果缓存进 `folded_globals` 供后续复用 (前向引用也能一次成形, 无需多趟)。
            // 这些全局本身是 `wide_int_bitmask` 之类的聚合常量, 当前 `ty` 即其类型。
            // 函数名/数组名不会进这两张表, 落回下面的取址/函数地址路径。
            if let Some(e) = folded_globals.get(name) {
                return Some(e.clone());
            }
            if let Some(init_expr) = obj_inits.get(name) {
                let f = cpp_static_initializer(
                    init_expr,
                    ty,
                    symbols,
                    layout,
                    const_value_map,
                    folded_globals,
                    obj_inits,
                )?;
                folded_globals.insert(name.clone(), f.clone());
                return Some(f);
            }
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
                    let lv = const_init_int(l, symbols, layout, const_value_map)?;
                    let rv = const_init_int(r, symbols, layout, const_value_map)?;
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
                ast::FloatConst::Float128(mut bits) => {
                    // 小端内存镜像：符号位在 bits[15] 的最高位。
                    bits[15] ^= 0x80;
                    ast::FloatConst::Float128(bits)
                },
            };
            Some(ast::Expr::Float {
                c: negated,
                span,
                ty: ty.clone(),
            })
        },
        // D731: 静态初值里的「取地址再解引用」(`*(&x)`) 等于对象 x 的**值** —— 典型是
        // gcc.cc 的 `static struct spec_list static_specs[] = { ..., *(&asm_spec), ... }`
        // (`INIT_STATIC_SPEC` 宏末位 `*PTR`, PTR=`&asm_spec`): 取的是全局 `asm_spec`
        // (一个 `const char *asm_spec = "..."`) 的初值, 即字符串字面量地址, 链接期可重定位。
        // 把 `*` 与 `&` 抵消后按 `x` 这个对象的值去折 (走 `Ident` 臂查 `obj_inits` 取它的
        // 链接期常量初值); x 的初值若折不出 → 返回 None 如实报错 (绝不静默零初始化)。
        // 仅当内层是 `&对象` 时成立; 解引用运行期指针 (`*p`) 仍落回 None。
        CppExpr::UnaryOp(crate::cpp::parser::UnaryOpKind::Deref, inner) => {
            // D731: 静态初值里的「取地址再解引用」(`*(&x)`) 等于对象 x 的**值** ——
            // gcc.cc 的 `static struct spec_list static_specs[]` 由 `INIT_STATIC_SPEC`
            // 宏末位 `*PTR` (PTR=`&asm_spec`) 取全局 `asm_spec` (一个 `const char *
            // asm_spec = "..."`) 的初值, 即字符串字面量地址, 链接期可重定位。把 `*` 与
            // `&` 抵消后按 x 的值去折 (走 `Ident` 臂查 `obj_inits`); x 的初值若折不出
            // ⇒ 返回 None 如实报错 (绝不静默零初始化)。解引用运行期指针仍落回 None。
            if let CppExpr::AddrOf(base) = inner.as_ref() {
                // D731: 静态初值里的「取地址再解引用」(`*(&x)`) 等于对象 x 的**值**。
                //   * x 在本 TU 有静态初值 → 直接折 x 的初值 (链接期常量, 如字符串地址)。
                //   * x 无静态初值 (static 对象零初始化) → 值为 0 (指针即 NULL), 链接期可表示。
                //     典型是 gcc.cc 的 `static const char *compiler_version;` 无初值, 但
                //     `static_specs[]` 的 `INIT_STATIC_SPEC("version", &compiler_version)`
                //     末位 `*&compiler_version` 取它的零初始化值。
                //   * x 的初值折不出 (真动态初始化) → 落回 None 如实报错。
                if let CppExpr::Ident(name) = base.as_ref() {
                    if !obj_inits.contains_key(name) {
                        return Some(ast::Expr::Int { v: 0, span: span.clone(), ty: ty.clone() });
                    }
                }
                return cpp_static_initializer(
                    base.as_ref(),
                    ty,
                    symbols,
                    layout,
                    const_value_map,
                    folded_globals,
                    obj_inits,
                );
            }
            None
        },
        _ => None,
    }
}

/// 把**一个或多个**（拼接的）字符串字面量源文本解码成带 `\0` 的初值字节，
/// 并包成 `Expr::String`。
///
/// `StrLit` 存的是**已去引号、未解转义**的源文本；静态初值要的是真实字节
/// （与 C 前端一致，末尾补 `\0`）。指针初值与数组初值共用这一份字节真源。
fn string_literal_init_expr(lex: &crate::cpp::const_text::StrLexeme) -> ast::Expr {
    // D65/D66: 内容 = [`StrEncoding::image`] 的**按编码宽度小端落盘**的字节镜像
    // (逐段解转义 + 结尾零码元), 所指类型 = 该编码的字符类型。此前这里恒按
    // `char` 逐字节, 于是 `const char16_t g[] = u"ab"` 的数据段是 3 个字节而 g++
    // 是 3 枚 `char16_t` (6 字节) —— 同一份源码两种数据段布局是不可接受的。
    let span = dummy_span();
    ast::Expr::String {
        data: lex.image(),
        span,
        ty: ast::Type::Ptr(Box::new(ast::QualType::new(lex.enc.ast_elem_ty()))),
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
    let rest: Vec<_> = cands.collect();
    // D1069/L21: 旧判据「链接名不同就歧义」把 glibc 的 `free`/`std_free`
    // 误判成重载 —— `<stdlib.h>` 在 C++ 下同时登记 `::free` 与 `std::free`
    // 两个符号, 类型完全相同 (都是 `void(void*)`), 是**同一个 C 函数**的两个
    // 链接名, 不是重载。真歧义只能是「类型不同」的重载集。这里只在所有候选
    // 类型完全一致时才把它们视作别名: 优先取链接名 == 源名的那个 (取 ::free
    // 而非 std::free, 与 C 侧符号一致), 其余情况逐字沿用旧判据。
    if rest.iter().any(|s| s.ty != first.ty) {
        // 真重载: 只有链接名全同才不歧义(旧口径)。
        if rest
            .iter()
            .any(|s| symbol_link_name(symbols, s) != symbol_link_name(symbols, first))
        {
            return None;
        }
        return Some(first);
    }
    // 到这里所有候选类型相同 —— 别名集。优先链接名恰为 `name` 的源名符号。
    let mut best = first;
    for s in std::iter::once(first).chain(rest.iter().copied()) {
        if symbol_link_name(symbols, s) == name {
            best = s;
            break;
        }
    }
    Some(best)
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
fn extern_param_ast_type(ty: &CxxType, symbols: &[CxxSymbol]) -> ast::Type {
    match ty {
        // D492: 枚举按 x86-64 SysV 的分类跟随其**底层整型**; 保持底层拼写,
        // 调用序列与返回值宽度才与声明一致 (`void*` 会改变 ABI 分类)。
        CxxType::Enum(id) => match symbols.get(id.0) {
            Some(sym) => extern_param_ast_type(&Sema::enum_underlying_ty(sym), symbols),
            None => ast::Type::Int,
        },
        CxxType::Bool => ast::Type::Bool,
        CxxType::Wchar => ast::Type::Int,
        CxxType::Char16 => ast::Type::Char16,
        CxxType::Char32 => ast::Type::Char32,
        CxxType::Integer { kind, .. } => match kind {
            IntKind::Char => ast::Type::Char,
            IntKind::SChar => ast::Type::SChar,
            IntKind::UChar => ast::Type::UChar,
            IntKind::Short => ast::Type::Short,
            IntKind::UShort => ast::Type::UShort,
            IntKind::Int => ast::Type::Int,
            IntKind::UInt => ast::Type::UInt,
            IntKind::Long => ast::Type::Long,
            IntKind::ULong => ast::Type::ULong,
            IntKind::LongLong => ast::Type::LongLong,
            IntKind::ULongLong => ast::Type::ULongLong,
            IntKind::Int128 => ast::Type::Int128,
            IntKind::UInt128 => ast::Type::UInt128,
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
                    extern_param_ast_type(ret, symbols)
                };
                (
                    r,
                    // `...` 不是形参也不是一种 ast 类型: 把它发进原型会让后端把
                    // **第一个变参**按指针分类 (落到 GP 而非 XMM 槽)。
                    params
                        .iter()
                        .filter(|p| !matches!(**p, CxxType::Ellipsis))
                        .map(|p| extern_param_ast_type(p, symbols))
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
            let conv = |t: BuiltinTy| extern_param_ast_type(&t.to_cxx(), symbols);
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
            home: None,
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
        // D311: `T&&` 也是引用类型, 特性位与 `T&` 同一档 (缺这一支会让右值引用形参
        // 在特性降级器眼里「不是引用」, 与它把 `&&` 当成 `&` 的老毛病是同一族)。
        MangleType::Reference { .. } | MangleType::RvalueReference { .. } => {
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
        // D358: 同一条扫描，`alignof` 的类型形也一样要进特性表。
        CppExpr::Alignof(crate::cpp::parser::SizeofArg::Type(t)) => {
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

    /// D321 sema 面：同一模板的**平铺编号**实例化链必须在 `MAX_TEMPLATE_DEPTH` 收口。
    ///
    /// `deep<N> -> deep<N+1>` 每层实例名只有一个前缀 (`__dcc_template_deep_n899`)，
    /// `instance_name_depth` 恒为 1，旧闸量不到这条链；`class_inst_counts` 按同模板
    /// 特化数计数才在第 901 层撞闸。形状刻意带一枚终止特化：链长**有限** (951 层)，
    /// 所以撤销该闸时本测试会立刻红在 `expect_err`，而不是像 `W3`/`W4` 那样挂到
    /// 超时 / OOM —— 牙必须确定性回红。g++ 默认 `-ftemplate-depth=900` 同侧拒。
    #[test]
    fn d321_flat_numbered_instantiation_chain_is_bounded() {
        let bounded = "\
            template <int N> struct deep { static const int v = deep<N + 1>::v; };\n\
            template <> struct deep<100> { static const int v = 0; };\n\
            int main(void) { return deep<0>::v; }\n";
        native_hir_of_src(bounded).expect("101 层的合法链不得被误拒");

        let runaway = "\
            template <int N> struct deep { static const int v = deep<N + 1>::v; };\n\
            template <> struct deep<950> { static const int v = 0; };\n\
            int main(void) { return deep<0>::v; }\n";
        let err = native_hir_of_src(runaway)
            .expect_err("951 层的同模板链必须撞 MAX_TEMPLATE_DEPTH 闸");
        assert!(err.contains("template instantiation depth"), "{err}");
        assert!(err.contains("901"), "{err}");
    }

    /// D315: `static_assert` 的条件必须被当成一个**模板使用点**。
    ///
    /// 判据是**双向**的, 因为这条缺陷的形状恰恰是「静默空过」: 折不出常量时
    /// `check_static_assert` 只打印警告并判 OK, 所以「`== 1` 编得过」在修复前**也**
    /// 成立 —— 只测正例等于没测。必须再加上「`== 9` 一定要失败」, 才能证明那个值
    /// 真的被算出来并被检查了。
    #[test]
    fn d315_static_assert_condition_drives_template_instantiation() {
        let ok = "\
            template <class T> struct Q { static constexpr int v = 1; };\n\
            static_assert(Q<int>::v == 1, \"\");\n";
        native_hir_of_src(ok).expect("Q<int>::v 必须折得出");

        let bad = "\
            template <class T> struct Q { static constexpr int v = 1; };\n\
            static_assert(Q<int>::v == 9, \"\");\n";
        let err = native_hir_of_src(bad)
            .expect_err("值算对了就该判假; 这里静默放过说明那条断言根本没被检查");
        assert!(err.contains("static assertion failed"), "{err}");

        // 体内那一形经 `CppStmt::Decl` 转进同一座收集器, 不许留第二个洞。
        let in_body = "\
            template <class T> struct Q { static constexpr int v = 1; };\n\
            void f() { static_assert(Q<int>::v == 9, \"\"); }\n";
        let err2 = native_hir_of_src(in_body)
            .expect_err("函数体里的 static_assert 同样必须被检查");
        assert!(err2.contains("static assertion failed"), "{err2}");

        // 护栏: 非模板类的限定常量折叠是另一条既有通路, 不能被本站改动弄坏。
        let plain = "\
            struct S { static const int v = 7; };\n\
            static_assert(S::v == 9, \"\");\n";
        let err3 = native_hir_of_src(plain).expect_err("普通类同样必须判假");
        assert!(err3.contains("static assertion failed"), "{err3}");
    }

    /// D199 机制 #2 / D297: **体内成员访问是一个完整性使用点**, 且当被访问对象是
    /// **引用**时, 它常常是该特化在整个 TU 里唯一的使用点。
    ///
    /// 本站从 `cpp::sema::tests` 搬过来, 因为机制本身就写在 native 管线里
    /// (Step 0 的模板注册表 + `RefSink` 的 `CppExpr::Member | PtrMember` 臂),
    /// 而裸 `Sema` 入口的注册表恒空 —— 原处那条红是一条**入口错配**, 不是缺能力。
    /// 源码同时按 g++ 复核过是合法 C++ (旧那份写 `gw () : S (0,0,64) {}`,
    /// `rs` 只有一个默认构造, g++ 直接拒绝 —— 拿一条非法源码钉「必须编得过」
    /// 等于把「dcc 比 g++ 宽」钉成判据)。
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
                   template <typename S> class gw : public S { public: gw () {} };\n\
                   template <bool SE, bool HDP> class rs : public storage_ref \
                     { public: rs () : storage_ref (0,0,64) {} };\n\
                   template <int N> class fws { public: static int from (const wref &, int); };\n\
                   template <int N> int fws<N>::from (const wref &x, int k) \
                     { return (int) x.len + (int) x.precision + k + N; }\n\
                   typedef int (*ref_fn) (const wref &, int);\n\
                   ref_fn pick ();\n\
                   ref_fn pick () { return &fws<64>::from; }";
        // 全 TU 没有任何一个 `wref` 对象: 唯一的完整性需求就是 `from` 体里那两处成员访问。
        native_hir_of_src(src)
            .unwrap_or_else(|e| panic!("引用形参的成员访问必须驱动隐式实例化: {e}"));

        // 反向护栏 (红线): 使用点**只准增加实例化候选, 不准放宽任何完整性检查**。
        // 非模板的不完整类型走引用 + 成员访问, g++ 报错, dcc 也必须报。
        let err = native_hir_of_src("struct Fwd;\nint f (const Fwd &x) { return x.a; }")
            .expect_err("不完整非模板类型的成员访问必须报错");
        assert!(err.contains("incomplete"), "实得: {err}");
    }

    /// D316 / D63: 枚举量作为非类型模板实参必须折出**它自己的值**。
    ///
    /// 原状: 折叠器只有一张「名字→整数」环境表, 表里从不收枚举量, 于是单态化代进
    /// 成员初值的那枚 `Ident("E_A")` 折不出, 发射端把「折不出」当正常值发 ——
    /// 实测产物 `movsxd -88(%r13), %rax` 读一枚从未写过的栈槽 (静默错值)。
    /// 判据双向: 只测「`== 65` 编得过」在修复前也成立 (折不出来就只警告并放行)。
    #[test]
    fn d316_enumerator_as_nontype_template_argument_folds() {
        let base = "\
            enum E { E_A = 65, E_B = E_A + 2 };\n\
            enum class C : unsigned { Red = 3, Green = Red + 1 };\n\
            template <int N> struct answer { static const int value = N; };\n";

        // 裸枚举量 + 由枚举量推出来的枚举量。
        for src in [
            format!("{base}static_assert(answer<E_A>::value == 65, \"\");\n"),
            format!("{base}static_assert(answer<E_B>::value == 67, \"\");\n"),
            // 显式整型转换 + 作用域枚举的限定拼写。
            format!("{base}static_assert(answer<(int)C::Red>::value == 3, \"\");\n"),
            format!("{base}static_assert(answer<(int)C::Green>::value == 4, \"\");\n"),
            // 枚举量直接作数组边界 (同一个折叠入口的另一个消费位点)。
            format!("{base}int arr[E_B];\nint use_arr() {{ return (int)sizeof arr; }}\n"),
        ] {
            native_hir_of_src(&src).expect("枚举量的值必须折得出");
        }

        // 反例必须**报错**: 折不出时只警告并放行, 那正是空过的形状。
        for (src, want) in [
            (
                format!("{base}static_assert(answer<E_A>::value == 66, \"\");\n"),
                "裸名折出来了就必须判假",
            ),
            (
                format!("{base}static_assert(answer<(int)C::Red>::value == 9, \"\");\n"),
                "作用域枚举同理",
            ),
        ] {
            let err = native_hir_of_src(&src).expect_err(want);
            assert!(err.contains("static assertion failed"), "{err}");
        }
    }

    /// D323: 块作用域 `static` 对象的常量初值必须**进数据段**, 而不是被丢掉。
    ///
    /// 原状有两层: parser 用 `is_static` 门把数组初值从 AST 里抹掉, 于是发射端
    /// 只按类型分配 .bss 零; guard 分支那**一条标量 `Store`** 也写不满聚合。
    /// 实测 `static const int a[2] = {5,9}` 读回 `0 0`、
    /// `static const char msg[] = "hi"` 读回**空串**、`static const P p = {4,8}`
    /// 读回栈垃圾, 而编译一律 rc=0 (静默错值 + 坏 `.o`)。
    ///
    /// 判据不能只看「编得过」: 那在修复前也成立。必须直接看产物 ——
    /// `__dcc_static_<n>` 这条全局定义**带着初始化式**。
    /// D320: 字符串字面量在常量求值里必须是一个**内容已知的对象**
    /// ([expr.const]/5)。
    ///
    /// 判据双向, 理由与 D315 同一枚坑: 折不出常量时 `check_static_assert` 只打印
    /// 警告并放行, 所以「`deref("a") == 97` 编得过」在修复前**也**成立 —— 只测正例
    /// 等于没测。反例那一组必须报 `static assertion failed`, 才能证明值真的算出来了。
    ///
    /// 覆盖的是同一份对象模型的六个消费形状: 字面量下标、字面量指针窗口、
    /// 解引用形参、递归里的 `s + 1`、具名 `constexpr char[]`、以及 GCC configure
    /// `11__test_constexpr` 的**模板**形状 (`strlen_c<char>`)。
    /// D313 [dcl.pre]/1: `decl-specifier-seq` 是三类说明符**可任意交错**的一组,
    /// 于是类型之后仍可出现 function-specifier。四条入口共用同一个消费点
    /// [`CppParser::take_decl_specs_after_type`]: 自由函数定义 / 顶层变量 /
    /// 块作用域变量 / 类内成员函数 —— 每一形修前都是硬错
    /// (`unsupported opaque declaration` 或 `unparsable class member declaration`)。
    ///
    /// 反向护栏两枚, 各自钉住一种「放宽过头」:
    ///   1. `int static m()` 的静态性必须**回到产物** —— 否则 `S::m()` 会带着
    ///      「非静态成员」的身份编过去, 而同一形状去掉 `static` 必须报
    ///      `member function call missing this argument`;
    ///   2. 类型之后那个 token 若是**普通标识符** (`constexprish`), 不得被当成
    ///      说明符吃掉 —— 消费判据只认关键字形态, `__inline` / `__forceinline`
    ///      这类 Ident 拼写一律不碰 (与 D68 同一条理由)。
    #[test]
    fn d313_decl_specifiers_may_follow_the_type() {
        for src in [
            r#"int constexpr g() { return 1; }
int main() { return g(); }"#,
            r#"unsigned long constexpr f() { return 2UL; }
int main() { return (int)f(); }"#,
            r#"inline int constexpr q() { return 5; }
int constexpr inline r() { return 6; }
int main() { return q() + r(); }"#,
            r#"static int constexpr z() { return 3; }
int main() { return z(); }"#,
            r#"int constexpr v = 8;
int main() { return v; }"#,
            r#"int main() { int constexpr v2 = 8; static int constexpr v3 = 9; return v2 + v3 - 17; }"#,
            r#"struct S { unsigned long constexpr m() const { return 4UL; } };
int main() { S s; return (int)s.m() - 4; }"#,
            r#"struct S { int static m() { return 3; } };
int main() { return S::m() - 3; }"#,
            // 模板 + `noexcept` 同形 (GCC configure `11__test_constexpr` 的原样拼写)。
            r#"template <typename T>
unsigned long constexpr h(T) noexcept { return 3UL; }
int main() { return (int)h(1) - 3; }"#,
        ] {
            if let Err(e) = native_hir_of_src(src) {
                panic!("类型后的说明符必须被接受: {e}");
            }
        }

        // 护栏 1: 没有 `static` 时同一调用点必须报错 ⇒ `static` 那一位真的落了产物。
        let err = native_hir_of_src(
            r#"struct S { int k() { return 1; } }
int main() { return S::k(); }"#,
        )
        .expect_err("非静态成员函数不得免 this 调用");
        assert!(err.contains("missing this argument"), "{err}");

        // 护栏 2: 普通标识符不是说明符。
        native_hir_of_src(
            r#"int constexprish() { return 2; }
int main() { return constexprish() - 2; }"#,
        )
        .expect("名为 constexprish 的函数不得被吃掉");
    }

    #[test]
    fn d320_string_literal_is_a_known_content_object() {
        // 正例: 断言被**真的判为真**才允许编过。
        for src in [
            r#"static_assert ("ab"[1] == 'b', "");"#,
            r#"constexpr char a = "ab"[1];
static_assert (a == 'b', "");"#,
            r#"static_assert (*("ab" + 1) == 'b', "");"#,
            r#"constexpr int deref (const char *s) { return *s; }
static_assert (deref ("a") == 97, "");"#,
            r#"constexpr int isnull (const char *p) { return p == nullptr ? 1 : 2; }
static_assert (isnull ("x") == 2, "");
static_assert (isnull (nullptr) == 1, "");"#,
            r#"constexpr unsigned long len_r (const char *s, unsigned long acc)
{
  return *s ? len_r (s + 1, acc + 1) : acc;
}
static_assert (len_r ("example", 0) == 7UL, "");"#,
            r#"constexpr unsigned long len_r (const char *s, unsigned long acc)
{
  return *s ? len_r (s + 1, acc + 1) : acc;
}
static_assert (len_r ("", 0) == 0UL, "");"#,
            r#"constexpr char msg[] = "hi";
static_assert (msg[1] == 'i', "");"#,
            r#"template < typename CharT >
unsigned long constexpr
strlen_c_r (const CharT *const s, const unsigned long acc) noexcept
{
  return *s ? strlen_c_r (s + 1, acc + 1) : acc;
}
template < typename CharT >
unsigned long constexpr
strlen_c (const CharT *const s) noexcept
{
  return strlen_c_r (s, 0UL);
}
static_assert (strlen_c ("example") == 7UL, "");"#,
            r#"template < typename CharT >
unsigned long constexpr
strlen_c_r (const CharT *const s, const unsigned long acc) noexcept
{
  return *s ? strlen_c_r (s + 1, acc + 1) : acc;
}
template < typename CharT >
unsigned long constexpr
strlen_c (const CharT *const s) noexcept
{
  return strlen_c_r (s, 0UL);
}
static_assert (strlen_c ("") == 0UL, "");"#,
        ] {
            if let Err(e) = native_hir_of_src(src) {
                panic!("正例被拒: {e}");
            }
        }

        // 反例: 每一枚都必须**判假**, 且失败原因就是那条断言。
        for (src, why) in [
            (
                r#"static_assert ("ab"[1] == 'a', "x");"#,
                "字面量下标取错字符",
            ),
            (
                r#"constexpr char a = "ab"[1];
static_assert (a == 'c', "x");"#,
                "相邻字符不得当成答案",
            ),
            (
                r#"constexpr int deref (const char *s) { return *s; }
static_assert (deref ("a") == 0, "x");"#,
                "解引用折出一个凭空 0",
            ),
            (
                r#"constexpr unsigned long len_r (const char *s, unsigned long acc)
{
  return *s ? len_r (s + 1, acc + 1) : acc;
}
static_assert (len_r ("example", 0) == 6UL, "x");"#,
                "递归长度少算一个",
            ),
            (
                r#"constexpr char msg[] = "hi";
static_assert (msg[1] == 'H', "x");"#,
                "具名 const 数组的内容",
            ),
            (
                r#"template < typename CharT >
unsigned long constexpr
strlen_c_r (const CharT *const s, const unsigned long acc) noexcept
{
  return *s ? strlen_c_r (s + 1, acc + 1) : acc;
}
template < typename CharT >
unsigned long constexpr
strlen_c (const CharT *const s) noexcept
{
  return strlen_c_r (s, 0UL);
}
static_assert (strlen_c ("example") == 8UL, "x");"#,
                "模板形状 (GCC configure 11__test_constexpr)",
            ),
        ] {
            let err = native_hir_of_src(src).expect_err(why);
            assert!(err.contains("static assertion failed"), "{why}: {err}");
        }

        // 不泄漏: 指针值不是整数。`(long)"abc"` 若把内部句柄当值交付, 数组边界会
        // 折出一个天文数字 (静默错值 + 坏 `.o`); 这里必须如实报「不是整型常量表达式」。
        let err = native_hir_of_src(r#"char buf[(long) "abc"]; int f() { return (int)sizeof buf; }"#)
            .expect_err("地址不得当作整数常量");
        assert!(err.contains("not an integer constant expression"), "{err}");
    }

    #[test]
    /// D53 [conv.bool]/1 + [expr.unary.op]/1 + [expr.log.and]: 「真值」是与同类型的零
    /// 比较, 不是截断低字节。
    ///
    /// 这一枚测的是**编译期那一半** (`parser::fold_int_const_expr` 与
    /// `cpp_const_eval::eval_const_val` 的 cast 臂): 它们过去对 cast 一律「形状不变、
    /// 值照抄」, 于是 `static_assert ((bool)5 == 1)` 被折成 `5 == 1` 而**硬错**。
    /// 运行期那一半 (`if (double)` / `(bool)3.5` / `bool f(){return 3.5;}`) 由夹具
    /// `cpp_abi_c_style_decls/d53_conv_bool.cpp` 与 g++ 逐字节比对钉住 —— 单位测只能
    /// 判「编不编得过」, 判不了产物里躺的值, 这里不拿它冒充。
    fn d53_conv_bool_compares_against_zero() {
        // 正例: 修复前每一枚都被折成假 (值被照抄), 因此它们**只可能**在修好后编过。
        for src in [
            r#"static_assert ((bool)5 == 1, "");"#,
            r#"static_assert ((bool)(1 << 8) == 1, "");"#,
            r#"static_assert ((bool)0 == 0, "");"#,
            r#"static_assert ((bool)5 + (bool)0 == 1, "");"#,
            r#"static_assert ((5 && 3) == 1, "");"#,
            r#"static_assert ((0 || 7) == 1, "");"#,
            r#"static_assert (!0 == 1, "");"#,
        ] {
            if let Err(e) = native_hir_of_src(src) {
                panic!("[conv.bool] 必须折成 0/1: {e}");
            }
        }

        // 反例: 归一化不能过头 —— 真值仍然要判得对。
        for (src, why) in [
            (r#"static_assert ((bool)5 == 0, "x");"#, "(bool)5 不是 false"),
            (r#"static_assert (!5 == 1, "x");"#, "!5 不是 true"),
            (r#"static_assert ((5 && 3) == 0, "x");"#, "短路结果不是 0"),
            (r#"static_assert ((0 || 0) == 1, "x");"#, "全假不能折成真"),
        ] {
            let err = native_hir_of_src(src).expect_err(why);
            assert!(err.contains("static assertion failed"), "{why}: {err}");
        }
    }

    #[test]
    fn d323_block_static_constant_initializers_land_in_data() {
        let shaped = |src: &str| {
            let mut p = CppParser::new(src.as_bytes(), "t.cpp");
            let decls = p.parse_top_level().expect("parse");
            let out = lower_decls_native(&decls).expect("lower");
            out.prog
                .decls
                .iter()
                .filter_map(|d| match d {
                    ast::Decl::Var(v) if v.name.name.starts_with("__dcc_static_") => {
                        Some((v.name.name.clone(), v.init.is_some()))
                    },
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        for src in [
            "int main() { static const int a[2] = {5, 9}; return a[0]; }",
            "int main() { static const char msg[] = \"hi\"; return msg[0]; }",
            "struct P { int x; int y; };\nint main() { static const P p = {4, 8}; return p.x; }",
            "int main() { static const char *const names[] = {\"ab\", \"cd\"}; return 0; }",
            "int main() { static int m[2][2] = {{1,2},{3,4}}; return m[1][0]; }",
            "int main() { static const double f[2] = {1.5, -2.25}; return 0; }",
        ] {
            let got = shaped(src);
            assert!(
                got.iter().any(|(_, has_init)| *has_init),
                "常量形状的块作用域 static 必须带着初始化式进数据段: {got:?}\n源码: {src}"
            );
        }

        // 反护栏 1: 标量的**运行期**初值仍走 guard (静态存储期只初始化一次),
        // 那条路不该被本本站的改动静默改成数据段。
        let dyn_scalar = shaped(
            "int g();\nint main() { static int d = g(); return d; }\nint g() { return 42; }",
        );
        assert!(
            dyn_scalar.iter().all(|(_, has_init)| !*has_init),
            "运行期标量初值不得被当成静态数据: {dyn_scalar:?}"
        );

        // 反护栏 2 (红线): 数组的运行期初值既不能静默归零, 也不能写成一枚指针 ——
        // 必须**如实报错**。修复前这一形安静地给出 `0 0`。
        let err = {
            let mut p = CppParser::new(
                b"int gv = 5;\nint main() { static int e[2] = {gv, 1}; return e[0]; }",
                "t.cpp",
            );
            let decls = p.parse_top_level().expect("parse");
            format!("{:?}", lower_decls_native(&decls).err().expect("动态数组初值必须硬错"))
        };
        assert!(err.contains("dynamic initializer"), "实得: {err}");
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
        // D612 之后这一形的**文案**会换一枚: 使用点带着书写的前缀走到注册表,
        // `b::W` 自匹配那一条声明 (前缀是 `b`, 与 `a::W` 不同名), 于是失败点从
        // 「找不到类」挪到「元数/推导」—— 两条都是**干净硬错**, 本站要守的从来是
        // 「不许静默代入 `a::W` 的默认把 `b::W<false>` 错接受」。文案按实测二选一,
        // `expect_err` 那一格才是这条护栏的本体。
        assert!(
            e.contains("unknown class type") || e.contains("deduction"),
            "必须是干净硬错, 实得: {e}"
        );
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
        // 本测只验「解析后的 AST 里能不能认出 typeid」—— 解析器**永远**只收到
        // 预处理之后的文本 (`dcc -E` 在前), 所以这里不写 `#include <typeinfo>`:
        // 一枚原样混进 token 流的 `#include <...>` 会被 D324 之后的恢复规则当成
        // 「一条还没结束的声明」一路吞到 `}` (角度括号不再是定界符), 于是本测
        // 检的就不再是特性识别, 而是那条恢复规则。
        let src = b"\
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
        // 与 detect_features_typeid 同理: 不给解析器喂预处理指令 (见那里的说明)。
        let src = b"\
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

    /// `X<Args>::type` 是**类型**而不是值: 折叠不许把它变成 `NonType` (`enable_if` 一系的
    /// 别名展开全靠这一格)。
    ///
    /// 修前这里断的是「节点仍是 `TplMember`」—— 那是「没被折成常量」的**代理**判据，
    /// 因为限定链在实参位上从不折得动（头段实例还没建，`instance_class_of` 只认缓存）。
    /// `D592` 把按需解析补上之后，代理就不再成立，也不该成立：[temp.arg.type]/3 说的正是
    /// 「别名实参代表它指名的类型」，于是 `enable_if<true,int>::type` 折成 `int` **才是对的**。
    /// 判据换回它本来说的那两问，两问都缺一不可：
    ///  * 正向 —— 命中偏特 `enable_if<true, T>` 的那一枚折到 `Int`（少这一半就是 `D592`
    ///    那格静默错值：两个实参两个键，`is_same<A,A>` 偏特化选不中，交回 `0`）；
    ///  * 反向 —— **没**命中的那枚（`enable_if<false,int>` 走主模板，体是空的）既不许塌成
    ///    `NonType`，也不许凭空得到一个 `Int`。SFINAE 的整条「替换失败不是错误」建在
    ///    这一问上：凭空折出类型等于把「没有这个成员」说成「有」。
    #[test]
    fn fold_leaves_typedef_member_alone_as_a_type() {
        let reg = registry_of(TRAITS_SRC);
        let chain = |b| {
            vec![MangleType::tpl_member(
                "enable_if",
                vec![MangleType::NonType(b), MangleType::Int],
                crate::cpp::mangle::TplSegment::new("type"),
            )]
        };
        let hit = reg.fold_args(&chain(1));
        assert_eq!(
            hit[0],
            MangleType::Int,
            "D592: 别名实参必须折成它所表示的类型 ([temp.arg.type]/3)"
        );
        let miss = reg.fold_args(&chain(0));
        assert!(
            !matches!(miss[0], MangleType::NonType(_)),
            "typedef 成员被误折成常量: {miss:?}"
        );
        assert_ne!(
            miss[0],
            MangleType::Int,
            "D592 反向: 主模板 `enable_if<false,int>` 没有 `type`, 不许凭空折出类型 (SFINAE): {miss:?}"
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

    #[test]
    fn d436_template_id_mem_init_parses_and_flattens_to_instance_name() {
        // D436 [class.base.init]/3: mem-initializer-id 写成 template-id 时, 整条成员声明
        // 过去被顶层容错降级成 Opaque —— 这一句就是「整条声明连同后面的字段一起被吞」那一步
        // 的牙 (下面 `parse_top_level` 后逐个 Opaque 即 panic)。摊平发生在 Step 0 之后的
        // `replace_template_types_in_decls` (真实管线 7111 那一步), 所以要跑到那一步之后再验:
        // mem-init id 的名字必须是实例名 (`__dcc_template_…`), 且 `template_args` 清空
        // (与基类子句同一 posture)。
        let src: &[u8] = b"\
struct Base { long v; Base() : v(0) {} Base(long x) : v(x) {} };
template <int A, int B> struct sel : Base { long tag; sel(long x) : Base(x), tag(A*100+B) {} };
struct DA : sel<2, 3> { long o; DA(long x) : sel<2, 3>(x), o(9) {} };
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse top level");
        for d in &decls {
            if let CppDecl::Opaque(text) = d {
                panic!("夹具里有声明被降级成 Opaque: {text:?}");
            }
        }
        let mut reg = collect_templates(&decls);
        let (rewritten, instantiated) =
            instantiate_templates_from_decls(&mut reg, &decls).expect("instantiate");
        let merged = merge_instantiated(filter_template_decls(&rewritten), instantiated);
        let all = replace_template_types_in_decls(&merged, &reg);
        // `o` (mem-init 之后的那个字段) 必须仍在类体里 —— 修前它随整条声明一起被吞。
        let da = all
            .iter()
            .find_map(|d| match d {
                CppDecl::Class(c) if c.name == "DA" => Some(c),
                _ => None,
            })
            .expect("DA 类必须在改写后的声明里");
        assert!(
            da.members
                .iter()
                .any(|m| matches!(m, CppDecl::MemberVar { name, .. } if name == "o")),
            "D436: `: sel<2,3>(x)` 之后的字段 `o` 不得被吞"
        );
        let init = da
            .members
            .iter()
            .find_map(|m| match m {
                CppDecl::Ctor { inits, .. } => Some(inits.first()),
                _ => None,
            })
            .flatten()
            .expect("DA 的构造函数必须带一条 mem-initializer");
        assert!(
            init.name.starts_with("__dcc_template"),
            "D436: template-id mem-init id 必须摊成实例名, 实得 {:?}",
            init.name
        );
        assert!(
            init.template_args.is_none(),
            "D436: 摊平之后 template_args 必须清空 (与基类子句同一 posture)"
        );
    }

    #[test]
    fn d437_bare_template_name_mem_init_flattens_to_base_but_field_shadows_it() {
        // D437 [class.base.init]/2 + [class.name]/2: mem-init id 写成**裸模板名** (`: sel(x)`)
        // 而基类是它的特化 (`: sel<5,6>`) 时, 裸名指的就是那枚直基 —— native 类摊平臂 (基类
        // 原始拼写与实例名同时可见的唯一处) 把它摊成 `__dcc_template_…`。
        // D425 同一条查找序的反向件: 一枚同名**字段**必须遮住裸模板名基类, 此时不许改写。
        let src: &[u8] = b"\
struct Base { long v; Base() : v(0) {} Base(long x) : v(x) {} };
template <int A, int B> struct sel : Base { long tag; sel(): tag(-999) {} sel(long x) : Base(x), tag(A*100+B) {} };
struct DF : sel<5, 6> { DF(long x) : sel(x) {} };
struct DG : sel<5, 6> { long sel; DG() : sel(3) {} };
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse top level");
        for d in &decls {
            if let CppDecl::Opaque(text) = d {
                panic!("夹具里有声明被降级成 Opaque: {text:?}");
            }
        }
        let mut reg = collect_templates(&decls);
        let (rewritten, instantiated) =
            instantiate_templates_from_decls(&mut reg, &decls).expect("instantiate");
        let merged = merge_instantiated(filter_template_decls(&rewritten), instantiated);
        let all = replace_template_types_in_decls(&merged, &reg);

        let ctor_init_of = |cls: &str| -> String {
            all.iter()
                .find_map(|d| match d {
                    CppDecl::Class(c) if c.name == cls => Some(c),
                    _ => None,
                })
                .and_then(|c| {
                    c.members.iter().find_map(|m| match m {
                        CppDecl::Ctor { inits, .. } => inits.first(),
                        _ => None,
                    })
                })
                .map(|i| i.name.clone())
                .unwrap_or_default()
        };

        // F 形: 裸名 id 摊成直基实例名。
        assert!(
            ctor_init_of("DF").starts_with("__dcc_template"),
            "D437: 裸模板名 mem-init id 必须摊成直基实例名, 实得 {:?}",
            ctor_init_of("DF")
        );
        // G 反向件: 同名字段遮蔽 ⇒ id 仍是字段名 `sel`, **不得**被摊成基类实例名。
        let dg_init = ctor_init_of("DG");
        assert_eq!(
            dg_init, "sel",
            "D437 反向件: 同名字段遮蔽裸模板名基类, id 不得被改写 (`class.base.init]/9` 查找序)"
        );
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
                CppDecl::Typedef { name, target, .. } if name == "type" => Some(target.clone()),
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
                CppDecl::Typedef { name, target, .. } if name == "type" && *target == MangleType::Long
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

    /// D603: 同一个特化被**两种拼写**请求时，合成实例声明只许留一条。
    ///
    /// 两种拼写 `Sized<(int) Outer::O14::oz>` / `Sized<3>` 折成同一个 `NonType(3)` 身份，
    /// 所以请求表里只许出现**一条** `__dcc_template_Sized_n3`（出现两条就是成员登记两遍，
    /// `sizeof` 3 会变 6 —— 第七节 `M4` 量的就是它）。合成声明的去重器本身另行直接钉：
    /// 同名类声明多来几条时只许留最早一条，别种声明一条不许动。
    #[test]
    fn d603_one_specialization_requested_by_two_spellings_lands_once() {
        let src = "\
struct Outer { enum O14 : int { oz = 3 }; };
template <int V> struct Sized { char buf[V]; static const int got = V; };
int a () { return (int) sizeof (Sized<(int) Outer::O14::oz>); }
int b () { return (int) sizeof (Sized<3>); }
";
        let mut p = CppParser::new(src.as_bytes(), "t.cpp");
        let decls = p.parse_top_level().expect("parse ok");
        let mut reg = collect_templates(&decls);
        let (_rewritten, inst) = instantiate_templates_from_decls(&mut reg, &decls)
            .expect("两种拼写的实参都要能实例化");
        let names = |items: &[(usize, InstPoint, CppDecl)]| -> Vec<String> {
            items
                .iter()
                .filter_map(|(_, _, d)| match d {
                    CppDecl::Class(c) => Some(c.name.clone()),
                    _ => None,
                })
                .collect()
        };
        let before = names(&inst);
        let at = inst
            .iter()
            .position(|(_, _, d)| matches!(d, CppDecl::Class(c) if c.name.ends_with("_n3")))
            .unwrap_or_else(|| panic!("D603: 两条拼写都没有产出 `Sized<3>` 的实例, 实得 {before:?}"));
        assert_eq!(
            before.iter().filter(|n| n.contains("Sized") && n.ends_with("_n3")).count(),
            1,
            "D603: 两种拼写折成同一身份, 请求阶段就只许一条 (两条即 `sizeof` 3 变 6), 实得 {before:?}"
        );
        // 去重器本身仍要钉住: 同名类声明多来几条时只留最早一条, 其余声明原样保留。
        let mut with_dup = inst.clone();
        let dup_decl = inst[at].clone();
        with_dup.push(dup_decl.clone());
        with_dup.push(dup_decl);
        let kept = names(&dedup_instance_decls_by_class(with_dup.clone()));
        assert_eq!(
            kept.iter().filter(|n| n.contains("Sized") && n.ends_with("_n3")).count(),
            1,
            "D603: 同一枚特化只许一条合成声明 (成员登记两遍 => `sizeof` 3 变 6), 实得 {kept:?}"
        );
        assert_eq!(
            kept.len(),
            names(&with_dup).len() - 2,
            "D603: 去重只许多吃掉同名的那几条, 别种声明一条不许动"
        );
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
        // 命名空间成员的 C 名带 `N_` 前缀 (与 `fn:N_wi_operatoreq…` 同一口径),
        // 所以这里只认「实例名里含 `__dcc_tplfn_` 与 `maybe_ne`」。
        assert!(
            labels
                .iter()
                .any(|l| l.contains("__dcc_tplfn_") && l.contains("maybe_ne")),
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

    /// D613 [basic.lookup.qual]/1 + [basic.lookup.classref]: 「书写点作用域」这一块事实
    /// 必须**长在节点上** —— 相对拼写在收集器 / 语义层 / `fold_arg` 之前就被补全一次,
    /// 于是三侧读到同一份文本 (与 `D612` 那次「补一格要回头点数七处」正相反)。
    ///
    /// 四条断言:
    ///  ① 裸名书写 (`A` 的成员体里写 `Box<4>::got`) 与类外定义 (`int A::rel(){ Box<6>::got; }`)
    ///    各自发射**带属主段**的实例名, 每枚恰好一次 ([temp.spec]/5);
    ///  ② 同一份书写 `Shadow::v` 在两个书写点 (`A` 与 `D`) 折出**两个值** ⇒ 两枚实例
    ///    (`n9` 与 `n1`), 而不是把两种书写塌成一枚 (`D170` 红线在这一形是反方向的:
    ///    它们本来就该是两枚);
    ///  ③ 反面: 没有任何一枚「丢掉属主段的合并体」 (`__dcc_template_Box_n*`) —— 它存在
    ///    就意味着两枚同名成员模板塌成一件, 静默错值;
    ///  ④ 形状件: 补全只有一座 (`q_decl` 一份、注册表那两座问答各被调一次),
    ///    第二座就是第二套口径的开始。
    #[test]
    fn d613_writer_scope_is_recorded_on_the_node_once() {
        const SRC: &str = "enum Shadow : int { v = 1 };\n\
             struct A { enum Shadow : int { v = 9 };\n\
             template <int V> struct Box { char buf[V]; static const int got = V; };\n\
             int bare () { return (int) Box<4>::got; }\n\
             int shr () { return (int) Box<Shadow::v>::got; }\n\
             int rel (); };\n\
             struct C { template <int V> struct Box { long long payload; static const int got = V; };\n\
             int bare () { return (int) Box<7>::got; } };\n\
             struct D { int shr () { return (int) A::Box<Shadow::v>::got; } };\n\
             int A::rel () { return (int) Box<6>::got; }\n\
             int main () { A a; C c; D d; return a.bare () + c.bare () + a.shr () + d.shr () + a.rel (); }\n";
        let names = d268_emitted_instance_names_of_src(SRC)
            .expect("D613: 裸名书写与类外定义都必须按书写点补全属主段 (修前整本 TU 硬错)");
        for expect in [
            "__dcc_template_A_Box_n4",
            "__dcc_template_C_Box_n7",
            "__dcc_template_A_Box_n6",
            "__dcc_template_A_Box_n9",
            "__dcc_template_A_Box_n1",
        ] {
            assert_eq!(
                names.iter().filter(|n| n.as_str() == expect).count(),
                1,
                "D613: {expect} 必须恰好一枚, 实得: {names:?}"
            );
        }
        assert!(
            !names.iter().any(|n| n.starts_with("__dcc_template_Box_n")),
            "D613: 没有属主段的合并体不该存在 (那正是两枚实体塌成一件的形状), 实得: {names:?}"
        );
        // ④ 形状件: 一座补全、两处问答, 各只一次。
        let code = include_str!("native.rs")
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or("");
        let count = |n: &str| code.matches(n).count();
        assert_eq!(
            count("fn qualify_relative_spellings(") + count("qualify_relative_spellings(&mut"),
            2,
            "D613: 补全只许一座定义 + 一处调用 (第二处调用就是第二套口径)"
        );
        assert_eq!(
            count("fn q_decl("),
            1,
            "D613: 声明层走查只许一份 (两份同形走查正是 `D292`/`D612` 点名的漂移来源)"
        );
        assert_eq!(
            count("reg.member_template_home(") + count("reg.const_written_at_scope("),
            2,
            "D613: 名字那一问与值那一问各被走查调一次, 不在别处再问一遍"
        );
    }

    /// D615 [basic.lookup.unqual]/7 + [union.name]/1 的同一条查找链: 类体里裸写的
    /// template-id 名, 若**书写点的包围链上根本没有**这枚成员模板, 不许按「本 TU 里
    /// 这枚名字只有一个属主」归到别的类上。
    ///
    /// 三条断言, 前两条是这一站要收的静默错值 (`w3`: 修前读 4 / g++ 拒;
    /// `w3b`: 两枚属主时修前就是硬错 —— 修复后两形必须同侧), 第三条是**不许收过头**:
    /// 书写点自己那一层有它时 (本类裸名 / 限定名两种书写) 仍是一枚实体。
    /// 命名空间那半壁 (`n` 内的裸名) 另有第四个断言 —— 它走的是
    /// `canonical_name` 的「唯一前缀归一」, 那条臂不许被这一站误伤。
    #[test]
    fn d615_bare_member_template_without_a_home_never_binds_a_foreign_owner() {
        let one = "struct A { template <int N> struct Box { static const int got = N; }; };\n\
             struct B { int f () { return (int) Box<4>::got; } };\n\
             int main () { B b; return b.f (); }\n";
        // 判据是**硬错**本身 (修前这一形编译通过并读 4, g++ 拒); 诊断落在被访问的成员
        // (`undeclared tpl static access: got`) 而不是点名 `Box` —— 登记时那句「诊断应点名
        // 那枚模板」按实测作废: 如实落空发生在查找口, 这里只钉「不再静默放行」。
        native_hir_of_src(one)
            .expect_err("D615: 书写点 B 没有那枚成员模板时必须硬错 (g++ 同样拒)");
        let two = "struct A { template <int N> struct Box { static const int got = N; }; };\n\
             struct C { template <int N> struct Box { static const int got = N * 100; }; };\n\
             struct B { int f () { return (int) Box<4>::got; } };\n\
             int main () { B b; return b.f (); }\n";
        native_hir_of_src(two)
            .expect_err("D615: 两枚属主各自都不在书写点链上时, 同样必须硬错");
        // 对照 (不许收过头): 书写点自己那一层有它 ⇒ 裸名照旧归一, 与限定名一枚实体。
        const OWN: &str = "struct A { template <int V> struct Box { static const int got = V; };\n\
             int via_bare () { return (int) Box<4>::got; }\n\
             int via_written () { return (int) A::Box<4>::got; } };\n\
             int main () { A a; return a.via_bare () + a.via_written (); }\n";
        let names = d268_emitted_instance_names_of_src(OWN)
            .expect("D615: 书写点自己有那枚成员模板时裸名照旧归一 (不许收成假拒)");
        assert_eq!(
            names.iter().filter(|n| n.as_str() == "__dcc_template_A_Box_n4").count(),
            1,
            "D615: 本类裸名与限定名仍是一枚实体, 实得: {names:?}"
        );
        // 嵌套类: 书写短名 `Inner`, 登记名 `A::Inner::Box` —— 书写点那一层必须能
        // 在限定键上认出来 (v4 那一形; 只看短名会把这一形误伤成假拒)。
        const NESTED: &str = "struct A { struct Inner { template <int N> struct Box { static const int got = N; };\n\
             int f () { return (int) Box<4>::got; } }; };\n\
             int main () { A::Inner i; return i.f (); }\n";
        let names = d268_emitted_instance_names_of_src(NESTED)
            .expect("D615: 嵌套类里裸写自己那一层的成员模板不许被落空");
        assert_eq!(
            names
                .iter()
                .filter(|n| n.as_str() == "__dcc_template_A_Inner_Box_n4")
                .count(),
            1,
            "D615: 嵌套类的成员模板按限定键发射一枚, 实得: {names:?}"
        );
        // 命名空间那一侧: 裸名在**同一命名空间**的类体里使用 —— 这不是「成员模板」,
        // 必须继续走 `canonical_name` 的唯一前缀归一 (按名找不到属主类就不许改写)。
        const NS: &str = "namespace n { template <class T> struct W { static const int v = 3; };\n\
             struct B { int f () { return (int) W<int>::v; } }; }\n\
             int main () { n::B b; return b.f (); }\n";
        let names = d268_emitted_instance_names_of_src(NS)
            .expect("D615: 命名空间模板的裸名书写不许被类内那一格误伤");
        assert!(
            names.iter().any(|n| n == "__dcc_template_n_W_int"),
            "D615: 命名空间模板仍按声明身份发射, 实得: {names:?}"
        );
    }

    /// D615 形状件: 「如实落空」只许落在**书写点作用域里查找的那一枚名字**上。
    ///
    /// `X<T>::rebind<U>::type` 的 `rebind` 只在 `X<T>` 的类作用域里查
    /// ([basic.lookup.qual]/1), 把它也当书写点作用域改写就会把榜首那枚
    /// `traits<C>::template init_cast<Arg>::type` 打成假拒 —— 尾段必须传 `false`。
    #[test]
    fn d615_only_writer_scope_names_are_failed_closed() {
        let code = include_str!("native.rs")
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or("");
        let count = |n: &str| code.matches(n).count();
        assert_eq!(
            count("fn q_name("),
            1,
            "D615: 名字问答只许一座 (两座就是两套『答不出』的口径)"
        );
        assert_eq!(
            count("reg.bare_name_is_member_template_of_a_class("),
            1,
            "D615: 『这枚裸名是别人类里的成员模板吗』只许问一次, 且只在补全那座里"
        );
        assert_eq!(
            count("q_name(&mut l.name, writer.class.as_deref(), reg, false)"),
            1,
            "D615: 成员尾段 (X<T>::rebind) 必须在**上一段那个类**里查, 不许按书写点落空"
        );
        assert_eq!(
            count("q_name(name, writer.class.as_deref(), reg, true)")
                + count("q_name(&mut b.name, writer.class.as_deref(), reg, true)")
                + count("q_name(&mut class.name, writer.class.as_deref(), reg, true)"),
            6,
            "D615: 书写点作用域里的名字 (类型树头两处 / 表达式两处 / 基类 / 特化类名) 各走一次。\n\
             D616: 表达式那一支由一条臂拆成 TplStaticAccess / TemplateIdent 两臂 (前者要下钻 `tail`)"
        );
    }

    /// D616 [temp.decls]/1.2 + [temp.inst]/1: **显式特化类体里的成员类模板**是这一枚
    /// 特化的成员 —— 从类外写全链 (`n::tr<int>::Box<3>::got`) 与从特化体内裸写
    /// (`Box<4>::got`) 都必须落到这枚成员模板的实例上, 值不许被同一 TU 里无关类的
    /// 同名成员模板改写 (修前 `p4` 静默读 4000, `p2`/`p5` 硬错)。
    ///
    /// 判据双向 (D315 口径): 值对必须编得过, 值错一格 (`== 3000`) 必须编不过 ——
    /// 只测正例时, 「折不出就静默放行」的老路也会判过, 等于没测。
    #[test]
    fn d616_full_spec_member_templates_are_registered_and_the_chain_lands() {
        const CHAIN: &str = "namespace n { template <class T> struct tr;\n\
             template <> struct tr<int> { template <int V> struct Box { static const int got = V; }; }; }\n\
             struct Other { template <int N> struct Box { static const int got = N * 1000; }; };\n\
             static_assert (n::tr<int>::Box<3>::got == 3, \"\");\n";
        native_hir_of_src(CHAIN)
            .expect("D616: p5 形 (类外写全链) 必须与 g++ 同值 3, 不许被无关类 Other::Box 抢走");
        const WRONG: &str = "namespace n { template <class T> struct tr;\n\
             template <> struct tr<int> { template <int V> struct Box { static const int got = V; }; }; }\n\
             static_assert (n::tr<int>::Box<3>::got == 3000, \"\");\n";
        native_hir_of_src(WRONG)
            .expect_err("D616: 值 3 必须真的被折出来 (判 3000 为假), 静默放行就等于没折");

        // 链尾实例按类型侧**同一条**命名公式成体 (`class_member_class_here` 的
        // `nested_instance_name(owner, short) + "_" + 实参键`), 且只有一枚。
        let names = d268_emitted_instance_names_of_src(CHAIN)
            .expect("D616: 链式静态访问的链尾类必须成体 (修前 p2/p5 是硬错)");
        assert!(
            names.iter().any(|n| n == "__dcc_template_n_tr_int_Box_n3"),
            "D616: 链尾实例名必须与类型侧命名公式逐字一致, 实得: {names:?}"
        );
        assert!(
            !names.iter().any(|n| n.contains("Other")),
            "D616: 无关类的同名成员模板不许被拉进 TU, 实得: {names:?}"
        );

        // p3/p4 的合形: 特化体内裸写 + 无关类同名成员模板在场 —— 值仍是 4 (不是 4000)。
        const BARE: &str = "struct Other { template <int N> struct Box { static const int got = N * 1000; }; };\n\
             template <class T> struct tr;\n\
             template <> struct tr<int> { template <int V> struct Box { static const int got = V; };\n\
             int f () { return (int) Box<4>::got; } };\n\
             int main () { tr<int> t; return t.f (); }\n";
        let names = d268_emitted_instance_names_of_src(BARE)
            .expect("D616: 特化体内裸写成员模板不许再撞上无关属主 (修前 p4 静默读 4000)");
        assert!(
            names.iter().any(|n| n == "__dcc_template_tr_int_Box_n4"),
            "D616: 特化体内裸写必须归到特化实例自己的成员模板, 实得: {names:?}"
        );

        // 书写点决定值: 同一枚链在 `n` 内写 (`Shadow::v` = 3) 与在全局写 (= 1) 是
        // **两枚**特化 ([temp.type]/1: 值才是身份) —— 并成一枚就是 `D170` 红线。
        // 修前读取口按**属主链**回退 (`D611`), 全局那一枚也答 3 (`d7d`)。
        const TWO_WRITERS: &str = "enum Shadow : int { v = 1 };\n\
             namespace n { enum Shadow : int { v = 3 };\n\
             template <class T> struct tr;\n\
             template <> struct tr<int> { template <int V> struct Box { static const int got = V; }; };\n\
             static_assert (tr<int>::Box<Shadow::v>::got == 3, \"\"); }\n\
             static_assert (n::tr<int>::Box<Shadow::v>::got == 1, \"\");\n";
        native_hir_of_src(TWO_WRITERS)
            .expect("D616: namespace 内写 3 / 全局写 1 (d7c/d7d 的合形) 各自按书写点折");
        const TWO_WRITERS_WRONG: &str = "enum Shadow : int { v = 1 };\n\
             namespace n { enum Shadow : int { v = 3 };\n\
             template <class T> struct tr;\n\
             template <> struct tr<int> { template <int V> struct Box { static const int got = V; }; };\n\
             static_assert (tr<int>::Box<Shadow::v>::got == 3, \"\"); }\n\
             static_assert (n::tr<int>::Box<Shadow::v>::got == 3, \"\");\n";
        native_hir_of_src(TWO_WRITERS_WRONG).expect_err(
            "D616: 全局书写点不许被属主链回退改写 (修前 d7d 读 3 / g++ 1), 判 3 为假",
        );
        let names = d268_emitted_instance_names_of_src(TWO_WRITERS)
            .expect("D616: 两个书写点的链尾实例都必须成体");
        for expect in ["__dcc_template_n_tr_int_Box_n3", "__dcc_template_n_tr_int_Box_n1"] {
            assert_eq!(
                names.iter().filter(|n| n.as_str() == expect).count(),
                1,
                "D616: {expect} 必须恰好一枚 (两个书写点是两枚特化, 不许并成一件), 实得: {names:?}"
            );
        }

        // 链式书写在**模板体**里: 体来自实例化前的登记副本, 实例化那一趟按模板的
        // **声明作用域**折一次 (与 D374 的 `fn_inst_ns` 同一坐标) —— 不折的话, 两个
        // 命名空间里同拼写的模板体会并进同一枚链尾实例, 后写者读前者的值。
        const CHAIN_IN_TPL: &str = "enum Shadow : int { v = 1 };\n\
             namespace n { enum Shadow : int { v = 3 };\n\
             template <class T> struct tr;\n\
             template <> struct tr<int> { template <int V> struct Box { static const int got = V; }; };\n\
             template <class T> int g () { return (int) tr<int>::Box<Shadow::v>::got; } }\n\
             int main () { return n::g<int> (); }\n";
        native_hir_of_src(CHAIN_IN_TPL)
            .expect("D616: 模板体里的链式书写 (d7e) 必须按属主声明层折成 3");
        let names = d268_emitted_instance_names_of_src(CHAIN_IN_TPL)
            .expect("D616: 模板体里的链尾实例必须成体");
        assert!(
            names.iter().any(|n| n == "__dcc_template_n_tr_int_Box_n3"),
            "D616: 链尾实参必须已按书写点折成值 3, 实得: {names:?}"
        );
        // 反面件 (`d7f`): 两枚模板体各在**自己的**命名空间里写同一拼写 —— 值 3 / 5
        // 是两枚实例 (修前并成一件, 静默读 `3 3`; g++ `3 5`)。
        const TWO_BODY: &str = "enum Shadow : int { v = 1 };\n\
             namespace n { enum Shadow : int { v = 3 };\n\
             template <class T> struct tr;\n\
             template <> struct tr<int> { template <int V> struct Box { static const int got = V; }; };\n\
             template <class T> int g () { return (int) tr<int>::Box<Shadow::v>::got; } }\n\
             namespace m { enum Shadow : int { v = 5 };\n\
             template <class T> int h () { return (int) n::tr<int>::Box<Shadow::v>::got; } }\n\
             int main () { return n::g<int> () + m::h<int> (); }\n";
        let names = d268_emitted_instance_names_of_src(TWO_BODY)
            .expect("D616: 两个模板体的链尾实例都必须成体");
        for expect in ["__dcc_template_n_tr_int_Box_n3", "__dcc_template_n_tr_int_Box_n5"] {
            assert_eq!(
                names.iter().filter(|n| n.as_str() == expect).count(),
                1,
                "D616: {expect} 必须恰好一枚 (值才是身份, 两枚模板体的书写点各在自己的命名空间), 实得: {names:?}"
            );
        }
    }

    /// D616 形状件: 链式静态访问的链只有**一条**落地路径 —— parser 把链尾带进 AST,
    /// 引用队列原样携带, native 侧按类型侧同一条命名公式成体; 不许在 sema / 改写口
    /// 另开第二条「按短名猜类」的路。
    #[test]
    fn d616_chained_static_access_has_exactly_one_landing_path() {
        let code = include_str!("native.rs").split("\n#[cfg(test)]").next().unwrap_or("");
        let count = |n: &str| code.matches(n).count();
        assert_eq!(count("fn instantiate_static_access_chain("), 1);
        assert_eq!(count("fn emit_chain_instance("), 1);
        assert_eq!(
            count("self.reg.member_link_instance("),
            1,
            "D616: 链段的类体只许从那一座入口取 (两处就是两套命名)"
        );
        assert_eq!(
            count("fn q_tail("),
            1,
            "D616: 链尾下钻只许一份 (类型树与表达式同一条, 实参按书写点折)"
        );
        assert_eq!(
            count("self.reg.declared_scope_path("),
            3,
            "D616: 书写点只从身份账回推 (类实例体 / 链尾实例 / 函数模板实例体三处落地)"
        );
        let tpl = include_str!("template.rs").split("\n#[cfg(test)]").next().unwrap_or("");
        assert_eq!(tpl.matches("pub fn member_link_instance(").count(), 1);
        assert_eq!(
            tpl.matches("pub fn class_decl_named(").count(),
            1,
            "D616: 按名字查类体只许有那一个公开入口"
        );
    }

    /// D617 [basic.lookup.qual]/1 + [temp.inst]: 链尾实例的**成员函数体**里再写一条
    /// 同头的链时 (`tr<int>::Box<2>::Inner<1>::val()` 体内写 `tr<int>::Box<Shadow::v>::got`),
    /// 内层段的段名已被书写点走查补全成**登记名** (`__dcc_template_n_tr_int::Box`),
    /// 而链下行问的是**这一层类体的成员** —— 段名归一与内层书写点的声明路径缺一不可。
    ///
    /// 双向 (D315 口径): `n` 里写 `Shadow::v` 必须折成 3 (链尾实例 `_Box_n3` 成体);
    /// 全局写同一拼写必须折成 1 (`_Box_n1`) —— 两处各得其所; 段名归一不许越权:
    /// 写完 **别处** 属主的段 (`tr<int>::Other::Box<3>::got`) 必须如实硬错。
    #[test]
    fn d617_sibling_chain_in_a_chain_instance_body_lands() {
        const NS_WRITE: &str = "namespace n { enum Shadow : int { v = 3 };\n\
             template <class T> struct tr;\n\
             template <> struct tr<int> {\n\
               template <int V> struct Box { static const int got = V;\n\
                 template <int W> struct Inner {\n\
                   static int val () { return (int) tr<int>::Box<Shadow::v>::got; } }; }; };\n\
             int f () { return tr<int>::Box<2>::Inner<1>::val (); } }\n\
             int main () { return n::f (); }\n";
        let names = d268_emitted_instance_names_of_src(NS_WRITE).expect(
            "D617: 链尾实例体内再写一条链 (d7j) 必须编得过 —— 修前 `undeclared tpl static access: got`",
        );
        assert!(
            names.iter().any(|n| n == "__dcc_template_n_tr_int_Box_n3"),
            "D617: 体内 `Shadow::v` 的书写点是 `n` (值 3), 内层链尾实例必须是 `_n3`, 实得: {names:?}"
        );
        assert!(
            !names.iter().any(|n| n == "__dcc_template_n_tr_int_Box_n1"),
            "D617: 内层链的书写点不许按合成名退回全局 (1) —— 那是走查路径没上行到声明处的症状, 实得: {names:?}"
        );
        // 两枚实例各一枚: 外层 `Box<2>` 与内层引用的 `Box<3>` 不许并成一件。
        for expect in ["__dcc_template_n_tr_int_Box_n2", "__dcc_template_n_tr_int_Box_n3"] {
            assert!(
                names.iter().any(|n| n == expect),
                "D617: {expect} 必须各成体 (值才是身份), 实得: {names:?}"
            );
        }

        // 同一个体换个书写点 (全局): 值 1，仍是那条链, 说明归一读的是**书写点**而不是属主。
        const GLOBAL_WRITE: &str = "enum Shadow : int { v = 1 };\n\
             template <class T> struct tr;\n\
             template <> struct tr<int> {\n\
               template <int V> struct Box { static const int got = V;\n\
                 template <int W> struct Inner {\n\
                   static int val () { return (int) tr<int>::Box<Shadow::v>::got; } }; }; };\n\
             int f () { return tr<int>::Box<2>::Inner<1>::val (); }\n";
        let names = d268_emitted_instance_names_of_src(GLOBAL_WRITE)
            .expect("D617: 全局书写点的同形必须编得过");
        assert!(
            names.iter().any(|n| n == "__dcc_template_tr_int_Box_n1"),
            "D617: 全局书写点必须折成 1 (反向件), 实得: {names:?}"
        );
        assert!(
            !names.iter().any(|n| n == "__dcc_template_tr_int_Box_n3"),
            "D617: 全局书写点不许读到 `n::Shadow` 的 3, 实得: {names:?}"
        );

        // 链尾成员是**函数** / **枚量**时同一条路 (d7j 的 `got` 不是特例)。
        const MEMBER_KINDS: &str = "namespace n { enum Shadow : int { v = 3 };\n\
             template <class T> struct tr;\n\
             template <> struct tr<int> {\n\
               template <int V> struct Box { static int fn () { return V; } enum { en = V };\n\
                 template <int W> struct Inner {\n\
                   static int val () { return (int) tr<int>::Box<Shadow::v>::fn () + (int) tr<int>::Box<Shadow::v>::en * 10; } }; }; };\n\
             int f () { return tr<int>::Box<2>::Inner<1>::val (); } }\n\
             int main () { return n::f (); }\n";
        native_hir_of_src(MEMBER_KINDS)
            .expect("D617: 链尾成员是静态函数 / 枚量时也必须落地 (落法不许只对静态常量有效)");

        // 假拒挡板: 书写点把短名归到**别的**类 (`D::Box`) 时, 链的查找点仍是前一段那个
        // 类 ([basic.lookup.qual]/1) —— 段名一律归到末段, 不比前缀 (拿前缀当判据,
        // 这一形修前是硬错 / g++ 3)。
        const WRITER_ELSEWHERE: &str = "template <class T> struct Head { template <int V> struct Box { static const int got = V; }; };\n\
             struct D { template <int V> struct Box { static const int got = V * 100; };\n\
               static int f () { return (int) Head<int>::Box<3>::got; } };\n\
             int main () { return D::f (); }\n";
        native_hir_of_src(WRITER_ELSEWHERE).expect(
            "D617: `Box` 的查找点是前一段类 (`Head`), 不是书写点 (`D`) —— 段名前缀不参与判据",
        );

        // 三级链: 第二段之后的嵌套实体名带上一层实例前缀, 再拼新前缀会把旧前缀夹在
        // 中间 (`…_Inner_n1_…_Box_n2_Inner_Innermost`) —— 链下行按
        // `nested_instance_name(新类名, 源短名)` 永远对不上 (修前第二段断链, 假拒)。
        const THREE_LEVEL: &str = "namespace n { enum Shadow : int { v = 3 };\n\
             template <class T> struct tr;\n\
             template <> struct tr<int> {\n\
               template <int V> struct Box { static const int got = V;\n\
                 template <int W> struct Inner { static const int got = W;\n\
                   template <int X> struct Innermost {\n\
                     static int val () { return (int) tr<int>::Box<Shadow::v>::got; } }; }; }; };\n\
             int f () { return tr<int>::Box<2>::Inner<1>::Innermost<1>::val (); } }\n\
             int main () { return n::f (); }\n";
        let names = d268_emitted_instance_names_of_src(THREE_LEVEL)
            .expect("D617: 三级链 (Box<2>::Inner<1>::Innermost<1>) 必须整条成体");
        for expect in [
            "__dcc_template_n_tr_int_Box_n2_Inner_n1_Innermost_n1",
            "__dcc_template_n_tr_int_Box_n3",
        ] {
            assert!(
                names.iter().any(|n| n == expect),
                "D617: {expect} 必须成体 (嵌套名逐层只接**本层**实例前缀), 实得: {names:?}"
            );
        }

        // 段名归一不许越权: 段名限定成**别处**的类 `tr<int>::Other::Box` 必须如实硬错
        // (g++: `'tr<int>::Other' has not been declared`), 不许被剥成短名静默收下。
        const FOREIGN: &str = "template <class T> struct Other { template <int V> struct Box { static const int got = V; }; };\n\
             template <class T> struct tr;\n\
             template <> struct tr<int> {\n\
               template <int V> struct Box {\n\
                 template <int W> struct Inner {\n\
                   static int val () { return (int) tr<int>::Other::Box<3>::got; } }; }; };\n\
             int main () { return tr<int>::Box<2>::Inner<1>::val (); }\n";
        native_hir_of_src(FOREIGN)
            .expect_err("D617: 段名的限定部分不指这一层类体时必须如实硬错, 剥短名静默收下就是错类型");
    }

    /// D617 形状件: 「实例前缀 → 声明路径」与「段名指这一层」各只有**一处**归一,
    /// 链下行 (`class_member_class_here`) 是段名的唯一消费点 —— 类型侧
    /// (`resolve_links`) 与表达式侧 (`member_link_instance`) 共用同一座。
    #[test]
    fn d617_chain_segment_name_has_one_normalizer() {
        let tpl = include_str!("template.rs").split("\n#[cfg(test)]").next().unwrap_or("");
        assert_eq!(tpl.matches("fn resolve_instance_prefixes(").count(), 1);
        assert_eq!(
            tpl.matches("self.resolve_instance_prefixes(").count(),
            2,
            "D617: 前缀上行只有两个入口 (declared_scope_path 的首跳 / 递归自身)"
        );
        assert_eq!(tpl.matches("fn segment_short_name_of<'a>(").count(), 1);
        assert_eq!(
            tpl.matches("self.segment_short_name_of(").count(),
            1,
            "D617: 段名归一只许有一个消费点 (class_member_class_here)"
        );
        assert_eq!(
            tpl.matches("pub fn declared_scope_path(").count(),
            1,
            "D617: 声明路径仍只有那一个公开入口"
        );
    }

    /// D426 [temp.decls]/1.2 + [class.members]/1 + [class.member.lookup]/2: **非模板类**
    /// 的成员模板在值对象上被调用 (`s.f (4)` / `p->f (x)` / 体内非限定 `g (x)`) 时,
    /// sema 没有符号可决议 (成员模板不建符号), 特化必须被**物化进宿主类体**。判据取
    /// 六面: 类外定义 / 构造决议 / 类内定义 / `const` 成员 / 基类属主 / 类模板实例。
    ///
    /// 双向 (D315 口径): 六面都必须编得过; 反向两枚必须编不过 —— ① `const` 对象调
    /// **非 const** 成员模板 (若物化时一律标成 `const`, 这里会被静默放行); ② 实参个数
    /// 与模板形参不符 (若落成了「见到成员模板就放行」, 这里也会被放行)。
    #[test]
    fn d426_value_object_member_templates_land_in_the_host_class() {
        const POSITIVE: &str = "struct S { int v; S () : v (2) {} template <class T> int f (T x); };\n\
             template <class T> int S::f (T x) { return v + (int) x; }\n\
             struct P { int v; P () : v (0) {} template <class T> P (const T &x); };\n\
             template <class T> P::P (const T &x) : v ((int) x * 10) {}\n\
             struct C { int v; C () : v (7) {} template <class T> int f (T x) const { return v + (int) x; } };\n\
             struct B { template <class T> int f (T x) { return (int) x + 10; } };\n\
             struct D : B {};\n\
             struct G { template <class T> int g (T x) { return (int) x * 2; }\n\
                        template <class T> int h (T x) { return g (x) + 1; } };\n\
             template <class T> struct Box { T base; Box () : base () {}\n\
                        template <class U> int m (U x) { return (int) base + (int) x; } };\n\
             int main () { S s; P p (3); const C c; D d; G g; Box<int> b; b.base = 6;\n\
                 return s.f (2) + p.v + c.f (1) + d.f (4) + g.h (4) + b.m (1); }\n";
        native_hir_of_src(POSITIVE).expect(
            "D426: 类外定义方法模板 / 类外定义构造模板 / 类内定义 / const 成员 / 基类属主 / \
             类模板实例 / 体内非限定调用七形都必须在物化后编得过 (修前都是 `member 'f' not found`)",
        );
        // 反向 ①: `const` 对象调用非 const 成员模板 —— g++ 拒, 物化不许把 cv 抹平。
        const CONST_WRONG: &str = "struct S { template <class T> int f (T x) { return (int) x; } };\n\
             int main () { const S s; return s.f (1); }\n";
        native_hir_of_src(CONST_WRONG)
            .expect_err("D426: 非 const 成员模板在 const 对象上必须被拒 (cv 在物化时不许丢)");
        // 反向 ②: 实参个数不符 —— 候选必须真的做过推导, 不许「见名即放行」。
        const ARITY_WRONG: &str = "struct S { template <class T> int f (T x) { return (int) x; } };\n\
             int main () { S s; return s.f (1, 2); }\n";
        native_hir_of_src(ARITY_WRONG)
            .expect_err("D426: 实参个数与模板形参不符必须被拒 (推导不许被落法旁路)");
        // 重载集偏序: `f (T)` 与 `f (T *)` 同时可行时, 首个可行会把 `int *` 塞进
        // `f (T)` (体内 `(int) x` 从指针截断, 实测硬错); [temp.func.order] 偏序必须
        // 选更特化的 `f (T *)`。这一形修前是**静默错值** (两枚都返回 int 时常量不同),
        // 这里用截断把选择结果变成编得过 / 编不过的判据。
        const OVERLOAD: &str = "struct S { template <class T> int f (T x) { return (int) x; }\n\
             template <class T> int f (T *x) { return (int) *x; } };\n\
             int main () { S s; int v = 4; return s.f (v) + s.f (&v); }\n";
        native_hir_of_src(OVERLOAD).expect(
            "D426: 成员模板重载必须按 [temp.func.order] 偏序选更特化者 (首个可行会截断指针)",
        );
    }

    /// D618 [temp.arg.explicit]/3 + [temp.names]/3: 被调名**带显式模板实参表**的那一族
    /// —— 后缀位 `s.f<int> (4)` 与依赖形 `s.template f<U> (x)`。判据双向:
    ///
    /// 正例六面: 后缀位 / 箭头位 / 依赖形 / 基类属主 / 类模板实例的依赖形 / 省略可推导
    /// 尾部 (`s.conv<int> (3, 4)`)。修前后缀位在 postfix 的 `.` 臂里整条落 `OpaqueStmt`,
    /// 依赖形停在 `member 'f' not found` (请求点只认裸 `Ident` 被调名), 尾部省略那一形
    /// 两条口径都不认。
    ///
    /// 反例三枚: ① `s.f<int> ("x")` —— 显式实参给了 `int`, 调用实参却是字符串; 若落法
    /// 「见名即放行」这里会被静默收下。② `s.f<long> (1)` 在只有 `Tr<long>` 有 `type`
    /// 的签名上 —— 若实参来自**推导**而不是书写, `T` 会推成 `int` 而剔光候选。
    /// ③ 宿主类里有**非模板**同名成员 (`int f (int)` + `template <class T> f (T)`):
    /// template-id 的「只有模板是候选」那一位本站交不到 sema, 放行即静默挑非模板那一支
    /// (实测读 4 / g++ 5) ⇒ 关门硬错, 真修在界外红线 `D622`。
    #[test]
    fn d618_explicit_member_template_args_reach_the_request_point() {
        const POSITIVE: &str = "struct S { template <class T> int f (T x) { return (int) x + 1; }\n\
             template <class U> int dep (U x) { return this->template f<U> (x); }\n\
             template <class T, class U> int conv (T a, U b) { return (int) a * 10 + (int) b; } };\n\
             struct B { template <class T> int f (T x) { return (int) x + 10; } };\n\
             struct D : B { };\n\
             template <class T> struct Box { template <class U> int m (U x)\n\
                 { return this->template f<U> (x); }\n\
                 template <class U> int f (U x) { return (int) x; } };\n\
             int main () { S s; S *p = &s; D d; Box<int> b;\n\
                 return s.f<int> (4) + p->f<long> (5) + s.dep (6) + d.f<int> (7)\n\
                        + b.m (8) + s.conv<int> (3, 4); }\n";
        native_hir_of_src(POSITIVE).expect(
            "D618: 后缀位 / 箭头位 / 依赖形 / 基类属主 / 实例类依赖形 / 省略可推导尾部\
             六形都必须在请求点交出**已给定的实参**后物化 (修前后缀位落 OpaqueStmt, \
             依赖形 member not found, 尾部省略那一形两条口径都不认)",
        );
        // 反向 ①: 显式实参与调用实参不兼容 —— 不许被「成员模板带实参表」的宽放行收下。
        const BAD_ARG: &str = "struct S { template <class T> int f (T x) { return (int) x; } };\n\
             int main () { S s; return s.f<int> (\"x\"); }\n";
        native_hir_of_src(BAD_ARG)
            .expect_err("D618: `s.f<int> (\"x\")` 必须被拒 (显式实参不是免检通行证)");
        // 反向 ①b: 省略尾部那一形同样要过调用实参这一问 —— `conv<char>` 的首位收不下 `"x"`。
        const BAD_PARTIAL: &str = "struct S { template <class T, class U> int conv (T a, U b)\n\
             { return (int) a + (int) b; } };\n\
             int main () { S s; return s.conv<char> (\"x\", 4); }\n";
        native_hir_of_src(BAD_PARTIAL).expect_err(
            "D618: 前缀实参 + 推导尾部那一形不许把不兼容的首位实参静默收下",
        );
        // 反向 ②: 实参来自书写而非推导 —— `Tr<int>` 没有 `type`, 只有显式给了 `long`
        // 才可行。落法若退回推导 (`1` 推成 `int`), 这里会被剔光候选而误拒正例。
        const EXACT: &str = "template <class T> struct Tr { };\n\
             template <> struct Tr<long> { typedef int type; };\n\
             struct S { template <class T> typename Tr<T>::type f (T) { return 0; } };\n\
             int main () { S s; return s.f<long> (1); }\n";
        native_hir_of_src(EXACT).expect(
            "D618: 候选选择必须用书写出来的实参 (推导会把 `1` 推成 int, 从而剔光候选)",
        );
        // 护栏: 不带实参表的那一族 (`s.f (4)`) 是 D426 的推导路, 不许被本站改动牵连。
        const IMPLICIT: &str = "struct S { template <class T> int f (T x) { return (int) x + 1; } };\n\
             int main () { S s; return s.f (4); }\n";
        native_hir_of_src(IMPLICIT).expect("D618: `s.f (4)` 的 D426 推导路必须逐字不动");
        // 关门那一格 (界外红线 `D622`): 非模板同名成员在场时, 「写成 template-id 就只有
        // 模板是候选」这一位交不到 sema —— 实测放行会**静默挑非模板那一支**
        // (`s.f<int> (4)` 读 4 / g++ 5)。交不出就关门: 这一形必须硬错。
        const COLLISION: &str = "struct S { int f (int x) { return x; }\n\
             template <class T> int f (T x) { return (int) x + 1; } };\n\
             int main () { S s; return s.f<int> (4); }\n";
        native_hir_of_src(COLLISION).expect_err(
            "D618: 非模板同名成员在场时 `s.f<int> (4)` 要关门 (放行即静默错值, 见 `D622`)",
        );
        // 同一座类体上不带实参表那一形 (`s.f (4)`, g++ 也答非模板的 4) 走 D426 的推导路,
        // 关门只许落在显式实参那一路。
        const COLLISION_DEDUCE: &str = "struct S { int f (int x) { return x; }\n\
             template <class T> int f (T x) { return (int) x + 1; } };\n\
             int main () { S s; return s.f (4); }\n";
        native_hir_of_src(COLLISION_DEDUCE)
            .expect("D618: 关门不许牵连 D426 的推导路 (同一座类体, 无实参表)");
    }

    /// D618 形状件: `.` / `->` 两个后缀位共用一个成员名解析入口; 显式实参那一路
    /// 与 D426 的推导路共用**同一座**宿主键查询 (`member_template_qname`) 与需求
    /// 清单写入口 (`push_member_demand`) —— 两条路各只加一层候选选择。
    #[test]
    fn d618_explicit_member_template_has_one_parse_site_and_one_request_point() {
        let code = include_str!("native.rs").split("\n#[cfg(test)]").next().unwrap_or("");
        let count = |n: &str| code.matches(n).count();
        assert_eq!(count("fn record_member_demand_explicit("), 1);
        // 两处: arm (d) 的对象表达式 (`s.f<int> (4)`) 与 D1057 的
        // 「当前类作用域里的非限定成员模板调用」(`m<Subclass> (...)`) ——
        // 后者在类体内部没有对象表达式可交, 只能按 `(*this)` 记需求; 两处
        // 共用同一座登记口 (候选选择与需求清单写入都不另开口径)。
        assert_eq!(
            count("self.record_member_demand_explicit("),
            2,
            "D618: 显式实参请求点只许 arm (d) 与 D1057 两处"
        );
        assert_eq!(
            count("fn member_template_qname("),
            1,
            "D618: 宿主键只许一座 (推导路与显式路同一口径)"
        );
        // 三处: 推导路 / 显式路 / G(opts-diagnostic) 的继承成员模板补全 ——
        // 最后一处只在「精确候选为空 + 名字形如 `C::f`」时借它还原注册表键。
        assert_eq!(count("self.member_template_qname("), 3);
        assert_eq!(
            count("fn push_member_demand("),
            1,
            "D618: 需求清单仍只有一个写入口 (两条候选选择路共用)"
        );
        assert_eq!(count("self.push_member_demand("), 2);
        assert_eq!(
            count("fn nontemplate_member_in_host("),
            1,
            "D618: 关门那一问只许一座 (`D622` 落地时替换它, 不在别处再判一遍)"
        );
        assert_eq!(
            count("self.nontemplate_member_in_host("),
            1,
            "D618: 关门只许一个消费点 —— 显式实参那一路, 推导路不许被牵连"
        );
        // 三个消费点: 一个写入口 (index_class)、D618 关门、D1106 的
        // 「模板候选全灭但基类里有普通成员重载 ⇒ 交回 sema」判定。
        assert_eq!(
            count(".class_plain_mfns"),
            3,
            "D618: 那张表只许一个写入口与两个查询点 (关门 / D1106 交棒)"
        );
        let tpl = include_str!("template.rs").split("\n#[cfg(test)]").next().unwrap_or("");
        assert_eq!(
            tpl.matches("pub fn normalize_args_for_member_call(").count(),
            1,
            "D618: 显式实参的候选选择只许一座 (交给 D279 的可行性过滤)"
        );
        // 两处: D618 成员模板的省略尾部, 与 D1060 自由函数路（显式前缀 +
        // 空形参包时改道前缀推导）—— 两处都复用的是 D222 那一座。
        assert_eq!(
            tpl.matches("self.normalize_args_partial(").count(),
            2,
            "D618: 省略可推导尾部不新开口径 —— 复用 D222 的前缀推导那一座"
        );
        let par = include_str!("parser.rs").split("\n#[cfg(test)]").next().unwrap_or("");
        assert_eq!(
            par.matches("fn finish_member_access(").count(),
            1,
            "D618: 成员名后缀只许一个解析点 (`.` 与 `->` 共用)"
        );
        assert_eq!(
            par.matches("self.finish_member_access(").count(),
            2,
            "D618: 两个后缀位各调一次"
        );
    }

    /// D426 形状件: 「成员模板调用 → 候选推导 → 物化 → 注入宿主类体」只有**一条**落地
    /// 路径, 两个请求点 (对象表达式 / D107 守卫放行的隐式 `this` 调用) 共用同一座
    /// `record_member_demand`, 物化与注入各一座。
    #[test]
    fn d426_member_specialization_has_one_landing_path() {
        let code = include_str!("native.rs").split("\n#[cfg(test)]").next().unwrap_or("");
        let count = |n: &str| code.matches(n).count();
        assert_eq!(
            count("fn record_member_demand("),
            1,
            "D426: 候选推导 + 需求登记只许一座 (对象表达式与非限定调用同一口径)"
        );
        assert_eq!(
            count("self.record_member_demand("),
            2,
            "D426: 两个请求点各调一次 (arm (d) 的对象表达式 / D107 守卫的隐式 this)"
        );
        // D1181: 清单条目带两个名字 (短名宿主 + 限定属主), 见 `push_member_demand`。
        assert_eq!(
            count(".push((host, owner.to_string(), canon.clone(), idx, resolved))"),
            1,
            "D426: 需求清单只许有一个写入口 (与构造需求同一套按需纪律)"
        );
        assert_eq!(count("fn materialize_member_specialization("), 1);
        assert_eq!(count("fn inject_member_fn_into_class("), 1);
        assert_eq!(
            count("fn as_member_fn_shape("),
            1,
            "D426: FreeFn → MemberFn 的形状转换只许一座 (typeof/const 都从这里过)"
        );
        assert_eq!(
            count("fn member_template_owner_via_bases("),
            1,
            "D426: 基类属主上溯只许一座 (方法调用与 D282 静态调用同一条)"
        );
        // 候选选择: 成员调用的偏序 + 「同指纹优先有体」各一座 —— 自由模板那条
        // `deduce_for_call` 的首个可行口径不许再被成员路借用 (实测静默错值)。
        let tpl = include_str!("template.rs").split("\n#[cfg(test)]").next().unwrap_or("");
        assert_eq!(
            tpl.matches("pub fn deduce_for_member_call(").count(),
            1,
            "D426: 成员调用只有一座候选选择入口 (偏序 + 有体优先)"
        );
        assert_eq!(
            count("deduce_for_member_call("),
            1,
            "D426: 调用点只许一处 (成员需求登记这一座)"
        );
        assert_eq!(
            tpl.matches("self.prefer_definition(").count(),
            4,
            "D426: 有体优先只一座; D618 加第三条选择路 (显式实参)、D1060 再加第四条 \
             (空包前缀推导 normalize_args_partial, 为修 pretty-print 的 push_back<pp_token_text>)。\
             四条各调一次, 都是 D426 那一座 prefer_definition 的合法入口, 不是第二套有体优先实现"
        );
    }

    /// D619 语义件: 对象表达式的静态类型**补不全**时, 成员模板的宿主键仍要落得下。
    ///
    /// 两格病因各自独立 (缺任何一格, 下面对应的那几形都落不进来):
    ///   ① 使用点交出的类名是 parser 剥过前缀的**末段短名** (`O::I i;` 的 `Class("I")`、
    ///      `struct J : IB` 的基名 `IB`), 而登记侧按**书写链**建键 (`O::I::f`);
    ///   ② 函数式构造 `S ()` / `O::I ()` 在 `infer_expr_ty` 里根本没有那一臂 (被调名既不是
    ///      全局函数也不是成员函数 ⇒ 整个对象表达式无类型)。
    /// 反面两格钉的是「不猜」: 两枚同短名的兄弟嵌套类 (链不唯一) 与 `void *` 上的 `->`
    /// 都**必须**维持硬错 —— 放开任何一格就是把别的类的成员模板注进别人的类体 (静默错值)。
    #[test]
    fn d619_object_type_chain_and_temporary_complete_the_member_template_host() {
        // ① 嵌套类对象 + ② 临时量 (登记时点名的两形), 外加箭头 / 引用 / 显式实参三面。
        const NESTED: &str = "struct O { struct I { int w = 7;\
             template <class T> int f (T x) { return (int) x + w; } }; };\n\
             int main () { O::I i; return i.f (4); }\n";
        native_hir_of_src(NESTED).expect("D619: `O::I i; i.f (4)` 的宿主键要还原成 `O::I::f`");
        const TEMP: &str = "struct S { int v = 7; template <class T> int f (T x) { return (int) x + v; } };\n\
             int main () { return S ().f (2); }\n";
        native_hir_of_src(TEMP).expect("D619: 临时量 `S ().f (2)` 要有类型 (被调名就是构造的类型)");
        const QUAL_TEMP: &str = "struct O { struct I { template <class T> int f (T x) { return (int) x; } }; };\n\
             int main () { return O::I ().f (4); }\n";
        native_hir_of_src(QUAL_TEMP)
            .expect("D619: 限定写出的临时量 `O::I ().f (4)` 同样按书写链落宿主");
        const ARROW_REF: &str = "struct O { struct I { int w = 7;\
             template <class T> int f (T x) { return (int) x + w; } }; };\n\
             int main () { O::I i; O::I *p = &i; O::I &r = i; return p->f (1) + r.f (2)\
             + i.template f<long> (3); }\n";
        native_hir_of_src(ARROW_REF)
            .expect("D619: 箭头 / 引用 / 显式实参三面写在嵌套类上都要落得下 (宿主同一枚)");
        // 嵌套基类写成**裸末段** (`struct J : IB`): 属主上溯那一格问的是同一条链还原。
        const SIBLING_BASE: &str = "struct O { struct IB { template <class T> int g (T x) { return (int) x; } };\
             struct J : IB { }; };\nint main () { O::J j; return j.g (5); }\n";
        native_hir_of_src(SIBLING_BASE)
            .expect("D619: 基类名写成裸末段时, 属主上溯也要按唯一链还原 (`O::IB::g`)");
        const NS_DEEP: &str = "namespace ns { struct Out { struct In { int k = 100;\
             template <class T> int f (T x) { return (int) x + k; } }; }\n\
             struct L1 { struct L2 { struct L3 { int m = 5;\
             template <class T> int f (T x) { return (int) x + m; } }; }; }; };\n\
             int main () { ns::Out::In a; L1::L2::L3 b; return a.f (1) + b.f (2); }\n";
        native_hir_of_src(NS_DEEP)
            .expect("D619: 命名空间里的嵌套类与三层嵌套各按自己的唯一链落宿主 (不许并成一格)");
        // 反面 ①: 两枚同短名的兄弟嵌套类都带同名成员模板 ⇒ 链不唯一 ⇒ 不猜。
        const AMBIGUOUS: &str = "struct A { struct SH { int a = 1;\
             template <class T> int g (T x) { return (int) x + a; } }; };\n\
             struct B { struct SH { int b = 10;\
             template <class T> int g (T x) { return (int) x + b; } }; };\n\
             int main () { A::SH x; return x.g (1); }\n";
        native_hir_of_src(AMBIGUOUS).expect_err(
            "D619: 短名对应两条链时不许挑一条 (挑错就是把别家的特化注进别人的类体)",
        );
        // 反面 ②: 被调对象根本不是一枚类 —— `void *` 上的 `->f` 仍必须硬错。
        native_hir_of_src("struct S { template <class T> int f (T x) { return (int) x; } };\n\
             int main () { void *p = 0; return p->f (1); }\n")
            .expect_err("D619: `void *` 上的 `->f` 不是类对象, 临时量那一臂不许把它当构造");
        // 护栏: D426/D618 已绿的形 (顶层对象 / 引用 / 箭头) 逐字不许被本站牵连。
        const CONTROL: &str = "struct S { int v = 7; template <class T> int f (T x) { return (int) x + v; } };\n\
             int main () { S s; S *p = &s; S &r = s; return s.f (4) + p->f (5) + r.f (6)\
             + S ().f (7); }\n";
        native_hir_of_src(CONTROL).expect("D619: 顶层对象的三面 + 临时量, D426/D618 的读数不许动");
    }

    /// D619 形状件: 「短名 → 唯一书写链」这一问只许有**一座**问答, 且两个读者
    /// (登记键的类段、宿主折回 AST 短名) 读同一座; 链表只有一处写入口。
    ///
    /// 钉住它的理由: 这条链还原是「使用点类名 vs 登记侧类名」这对身份的**唯一**换算,
    /// 各写一份时两侧会在「兄弟嵌套类同名」那一格分叉 —— 一侧猜、另一侧不猜,
    /// 结果是把特化注进别家的类体 (静默错值)。
    #[test]
    fn d619_written_chain_is_one_question_with_two_readers() {
        let code = include_str!("native.rs").split("\n#[cfg(test)]").next().unwrap_or("");
        let count = |n: &str| code.matches(n).count();
        let tpl = include_str!("template.rs").split("\n#[cfg(test)]").next().unwrap_or("");
        assert_eq!(
            tpl.matches("pub fn unique_class_chain(").count(),
            1,
            "D619: 唯一链那一问只许一座"
        );
        assert_eq!(
            tpl.matches("self.class_scope_chains.entry(").count(),
            1,
            "D619: 链表只许有一处写入口 (与 `class_outer_scopes` 同一建表点)"
        );
        assert_eq!(count("fn class_written_chain("), 1);
        assert_eq!(
            count("self.class_written_chain("),
            2,
            "D619: 两个读者 (登记类段 / 宿主折回短名) 各读一次, 不许第三个"
        );
        assert_eq!(count("fn registered_class_part_of("), 1);
        assert_eq!(
            count("self.registered_class_part_of("),
            2,
            "D619: 「这一格登记在哪个类段下」只许一座问答, 读者两处 (对象格 / 基类格)"
        );
        assert_eq!(count("fn member_host_of("), 1);
        assert_eq!(
            count("self.member_host_of("),
            1,
            "D619: 链 → AST 短名的折回只许在需求清单那一个写入口里做"
        );
        assert_eq!(count("fn temporary_class_ty("), 1);
        assert_eq!(
            count("temporary_class_ty(env, "),
            3,
            "D619: 临时量那一臂三处读者 (裸名 / 限定名 / D1059 的 TemplateIdent m<T>() 形), \
             判据只一座 temporary_class_ty; 第三处为修 pretty-print 的 auto 推导合法新增, \
             不是第二套函数式构造折回"
        );
    }

    /// D621 语义件: 显式模板实参撞上「标量 / 指针」同名重载时, 候选选择要看**形参表**。
    ///
    /// `g (T)` 与 `g (T *)` 在 `g<int>` 下两枚都代得进 (`T = int`), 分开它们的只有形参:
    /// 实参是 `int *` 时标量那一枚**确定不可行** ([conv.ptr]/1 —— 指针到整型 / 浮点 / `bool`
    /// 没有标准转换)。修前 `params_accept_call_args` 的否决只认「两侧都是类族 / 指向类族的
    /// 指针引用而类型不同」, 标量 vs 指针不在其上 ⇒ 永远选中第一枚, 调用点随后硬错
    /// `cannot convert 'int *' to 'int' in call argument` (g++ `1 2`)。
    ///
    /// 三枚反面对各自把关: ① **数组实参** (`int arr[2]` → `k<int> (arr)`) 同样不许进标量形参;
    /// ② 反方向 (形参指针 / 实参整型) 不许剪 —— 空指针常量 `0` 的合法通道 ([conv.ptr]/4),
    /// 这一问手上只有类型看不见「是不是常量零」; ③ 类族那一族 (D279 的 `is_a` / `dyn_cast` 面)
    /// 逐字不许被牵连 —— 枚 / 类不在这次新加的标量集里。
    #[test]
    fn d621_explicit_args_separate_scalar_and_pointer_by_the_parameter_list() {
        const OK: &[(&str, &str)] = &[
            (
                "struct S { template <class T> int g (T x) { return 1; }\n\
                 template <class T> int g (T *x) { return 2; } };\n\
                 int main () { S s; int v = 3; int *p = &v; return s.g<int> (p); }\n",
                "显式 `g<int> (p)` 要选中 `g (T *)` (修前选中 `g (T)` ⇒ 下游硬错)",
            ),
            (
                "template <class T> int fg (T x) { return 1; }\n\
                 template <class T> int fg (T *x) { return 2; }\n\
                 int main () { int v = 3; int *p = &v; return fg<int> (p); }\n",
                "自由函数同形 —— 缺口在 D279 那条口径本身, 不在成员那一路",
            ),
            (
                "struct S { template <class T> int g (T x) { return 1; }\n\
                 template <class T> int g (T *x) { return 2; } };\n\
                 int main () { S s; int v = 3; return s.g<int> (v); }\n",
                "标量实参那一形不许被新否决剪掉 (反向件: 选成 `g (T *)` 才是错)",
            ),
            (
                "struct A { template <class T> int k (T *x) { return (x == 0) ? 3 : 4; } };\n\
                 int main () { A a; return a.k<int> (0); }\n",
                "形参指针 / 实参整型那一格保持不剪 (空指针常量的合法通道)",
            ),
            (
                "struct C { int n; };\nstruct S { template <class T> int h (T x) { return 1; }\n\
                 template <class T> int h (T *x) { return 2; } };\n\
                 int main () { S s; C c; return s.h<C> (c) + s.h<C> (&c); }\n",
                "类族那一族 (D279 的 `is_a` / `dyn_cast` 面) 逐字不动",
            ),
        ];
        for (src, why) in OK {
            native_hir_of_src(src).unwrap_or_else(|e| panic!("D621: {why} ⇒ {e}"));
        }
        // 数组实参衰减成指针 ⇒ 同一枚否决的另一半 (修前两枚都代得进, 选中 `k (T)`)。
        const ARR: &str = "struct A { template <class T> int k (T x) { return 1; }\n\
             template <class T> int k (T *x) { return 2; } };\n\
             int main () { A a; int arr[2] = {7, 8}; return a.k<int> (arr); }\n";
        native_hir_of_src(ARR).expect("D621: `k<int> (arr)` 的数组实参不许进标量形参 (选 `k (T *)`)");
        // 只有一枚标量形参时, 指针实参必须**如实硬错** —— g++ 同一形拒
        // (`invalid conversion from 'int*' to 'int'`)。
        const SOLO: &str = "struct A { template <class T> int k (T x) { return 1; } };\n\
             int main () { A a; int v = 3; int *p = &v; return a.k<int> (p); }\n";
        native_hir_of_src(SOLO).expect_err(
            "D621: 没有可行候选时如实硬错 —— 新增的标量侧否决不许顺手放宽下游",
        );
    }

    /// D621 形状件: 标量侧那一问只许**一座**, 且只挂在 `call_arg_compatible` 上 ——
    /// 成员调用那一路 (`D618` 接进 `normalize_args_for_call`) 读的是同一条口径,
    /// 各写一份就会让「成员 / 自由」两路对同一对重载给出不同候选。
    #[test]
    fn d621_scalar_veto_has_one_source_and_one_hook() {
        let tpl = include_str!("template.rs").split("\n#[cfg(test)]").next().unwrap_or("");
        assert_eq!(
            tpl.matches("fn scalar_param_rejects_pointer_arg(").count(),
            1,
            "D621: 标量侧可行性那一问只许一座"
        );
        assert_eq!(
            tpl.matches("scalar_param_rejects_pointer_arg(param, arg)").count(),
            1,
            "D621: 只许挂在 `call_arg_compatible` 那一处 (两路候选共用它)"
        );
        assert_eq!(
            tpl.matches("fn call_arg_compatible(").count(),
            1,
            "D279/D621: 形参可行性判据只有一座"
        );
    }

    /// D612 [temp.names]/1 + [temp.spec]/5: 两枚**同名成员类模板** (`A::Box` 与
    /// `C::Box`) 是两枚实体, 各带自己的体; 使用点书写的那段属主链必须活着走到注册表
    /// (语法层丢前缀 → 两侧都按裸末段问表 → `canonical_name` 见前缀集 size>1 就不猜
    /// → 整本 TU 硬错, 实测首错 `undeclared tpl static access: got`)。
    ///
    /// 三条断言按 D268 同一口径: ① 编得过 (值路), ② 每枚特化恰好发射一次且带属主段,
    /// ③ 反面 —— 那枚「没有属主段的合并体」不许存在 (它存在就意味着两个体塌成一件,
    /// 静默错值而不是错码)。④ 再加一形「限定与裸名两种书写同一枚实体」: 单枚成员模板
    /// 时裸名归一 (D268 的 `[only]` 支) 不许被本站改动打断。
    #[test]
    fn d612_two_same_named_member_templates_land_two_instances() {
        const SRC: &str = "struct A { template <int V> struct Box { char buf[V]; static const int got = V; }; };\n\
             struct C { template <int V> struct Box { long long payload; static const int got = V * 10; }; };\n\
             int main () { return (int) A::Box<4>::got + (int) C::Box<4>::got\n\
                            + (int) sizeof (A::Box<2>) + (int) sizeof (C::Box<2>); }\n";
        let names = d268_emitted_instance_names_of_src(SRC)
            .expect("D612: 两枚同名成员模板的限定书写必须各自成立 (修前整本 TU 硬错)");
        for expect in [
            "__dcc_template_A_Box_n4",
            "__dcc_template_C_Box_n4",
            "__dcc_template_A_Box_n2",
            "__dcc_template_C_Box_n2",
        ] {
            assert_eq!(
                names.iter().filter(|n| n.as_str() == expect).count(),
                1,
                "D612: {expect} 必须恰好一枚 (属主段是身份的一部分), 实得: {names:?}"
            );
        }
        assert!(
            !names
                .iter()
                .any(|n| n == "__dcc_template_Box_n4" || n == "__dcc_template_Box_n2"),
            "D612: 裸末段那枚合并体不该存在 —— 它在修前正是使用点手上唯一的那把键, 实得: {names:?}"
        );
        // ④ 单枚成员模板: 限定与裸名两种书写同一枚实体 (`canonical_name` 的唯一前缀归一)
        const ONE: &str = "struct A { template <int V> struct Box { static const int got = V; };\n\
             int via_bare () { return (int) Box<4>::got; }\n\
             int via_written () { return (int) A::Box<4>::got; } };\n\
             int main () { A a; return a.via_bare() + a.via_written(); }\n";
        let names = d268_emitted_instance_names_of_src(ONE)
            .expect("D612: 单枚成员模板时两种书写必须都成立 (归一那支不许被改动打断)");
        assert_eq!(
            names.iter().filter(|n| n.as_str() == "__dcc_template_A_Box_n4").count(),
            1,
            "D612: 两种书写 = 一枚实体 ([temp.spec]/5), 实得: {names:?}"
        );
        assert!(
            !names.iter().any(|n| n == "__dcc_template_Box_n4"),
            "D612: 裸名那一形必须折到属主名下, 不许另发一枚无主实例, 实得: {names:?}"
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

    /// D331: 类内的**变参成员**登记之后，布局必须照常 —— 这条判据只看得到「字段还在不在」。
    ///
    /// 修复前 `template <typename... Cs> constexpr poly (const Cs &...);` 在类体里被降级成
    /// `CppDecl::Opaque`（sema 那一臂是硬错，D324），首错文本
    /// `unparsable class member declaration in class 'poly'` 就是 `gcc/poly-int.h:1152`
    /// 在 generator TU 上的形状。判据链与 AST 层的登记证据都在 parser 侧那一枚
    /// (`d331_variadic_class_member_is_parsed_and_registered`)；这里钉的是**产物**：
    /// 变参成员之后的 `int n; char tag;` 的 `sizeof` / `offsetof` 必须是 g++ 的真值，
    /// 而非模板构造函数仍按 [over.match.best] 赢得重载。
    ///
    /// 双向：`== 9` / `== 1` / `== 5` 三形都实测硬报 `static assertion failed`
    /// （折不出时 `check_static_assert` 只警告并放行 —— 只测正例等于没测，D315 同因）。
    /// 反向护栏有两枚，各自钉一种「放宽过头」：parser 那一枚钉住同一条判据**不许**把
    /// `template <typename... Cs> ~poly ();` 登记成合法析构函数（[class.dtor]/1，
    /// g++ 直接拒绝）；这里钉住「类里没有这条成员」必须是响亮且点名成员的失败。
    #[test]
    fn d331_variadic_class_member_keeps_the_layout_and_the_non_template_ctor() {
        const HEAD: &str = "struct poly {\n\
             template <typename... Cs> constexpr poly (const Cs &...);\n\
             template <typename... Cs> constexpr int count (const Cs &...);\n\
             poly (int v) : n (v) {}\n\
             int n;\n\
             char tag;\n\
             };\n";
        for want in [
            "static_assert (sizeof (poly) == 8, \"\");\n",
            "static_assert (__builtin_offsetof (poly, n) == 0, \"\");\n",
            "static_assert (__builtin_offsetof (poly, tag) == 4, \"\");\n",
        ] {
            let src = format!("{HEAD}{want}int main() {{ poly p (5); return p.n - 5; }}\n");
            if let Err(e) = native_hir_of_src(&src) {
                panic!("变参成员登记后字段布局必须是真值, 断言 {want} 应当成立: {e}");
            }
        }
        // 反例: 每一形都要**真的红**, 否则上面那三枚绿可能是空过。
        for (bad, why) in [
            ("static_assert (sizeof (poly) == 9, \"neg\");\n", "尺寸不得冒充真值"),
            ("static_assert (__builtin_offsetof (poly, n) == 1, \"neg\");\n", "n 的偏移"),
            ("static_assert (__builtin_offsetof (poly, tag) == 5, \"neg\");\n", "tag 的偏移"),
        ] {
            let src = format!("{HEAD}{bad}int main() {{ poly p (5); return p.n - 5; }}\n");
            let err = native_hir_of_src(&src).expect_err(why);
            assert!(
                err.contains("static assertion failed"),
                "{why}: 期望硬报断言失败, 实得 {err}"
            );
        }

        // 反向护栏: 类里**没有**这条成员时仍须响亮且点名地失败 —— 红线是
        // 「静默当成没有这个成员再给个 0」, 不是「暂不能实例化」。变参成员模板
        // 本身从 `D426` 站起可实例化 (类内 / 类外两形都物化进宿主类体), 这里
        // 不能再拿它当必红件。
        let err = native_hir_of_src(
            "struct S { int n; }\n\
             int main() { S s; s.n = 1; return s.count (1, 2); }\n",
        )
        .expect_err("类里没有这条成员时必须硬错");
        assert!(
            err.contains("member 'count' not found"),
            "失败必须点名那条缺失的成员, 实得: {err}"
        );

        // D426 正面牙: 同一形 (变参成员模板**仅声明**) 的调用点今天必须落地 ——
        // g++ 对同一形也只在链接期才失败 (`undefined reference`), 编译期拒绝是假拒。
        // 产物的「没有体」由链接期管, 不在 HIR 层判。
        native_hir_of_src(
            "struct S { template <typename... Cs> int count (const Cs &...); int n; }\n\
             int main() { S s; s.n = 1; return s.count (1, 2); }\n",
        )
        .expect("D426: 变参成员模板调用不得再被当成 member not found");
    }

    /// D314: 表达式位置的**空模板实参表** `Name<>` 必须折得出真值。
    ///
    /// 修复前 `static_assert (sum<>::value == 0, "")` 报
    /// `unsupported opaque declaration: (sum<>::value == 0, "")` —— GCC configure
    /// 探针块 `11__test_variadic_templates` 的首错。文法侧的理由在 parser 那一枚
    /// (`d314_empty_template_argument_list_is_an_explicit_empty_table`)：
    /// [temp.arg]/1 的实参表是 `_opt`，空表如实登记成 `args = []`。
    /// 这里钉的是三种**消费拼写**都真的算出了值:
    ///   * `total<>()` —— 零显式实参的调用 (constexpr 函数模板);
    ///   * `sum<>::value` —— 类模板静态成员访问;
    ///   * `pack<>::n` —— 同一形在全局/成员常量上。
    /// 判据双向：三形各自的**反例**必须硬报 `static assertion failed`。
    /// 为什么必须带反例: 折不出值时只警告并放行, 「`== 8` 也编得过」在修复前后
    /// 都成立 (D315/D316 同一枚坑)。
    ///
    /// 刻意**不**写两形, 因为它们今天折不出、只会留下 `not evaluatable` 警告把「空过」
    /// 钉成「绿」：
    ///   * `sizeof (pack<>)` —— 模板实例的 `sizeof` 不参与常量求值, 非空实参
    ///     `sizeof (pack<int>)` 同状 (实测两形都只警告), 属存量债;
    ///   * `total<>() + sum<>::value` —— 「常量求值里的 Call 与模板静态成员访问
    ///     混在同一元运算里」整条折不出, 与非空实参 `h<int>() + sum<>::value` **完全
    ///     同状** (实测), 也是存量债, 不是 `<>` 独有的。
    /// 运行期那一半 (含两种拼写相加的 `fold=12`) 由交叉验证夹具
    /// `d314_empty_template_argument_list.cpp` 逐值对着 g++ 钉住。
    #[test]
    fn d314_empty_template_argument_list_folds_both_ways() {
        const HEAD: &str = "template <typename... A> constexpr int total () { return 7; }\n\
             template <int... Ns> struct sum { static const int value = 0; };\n\
             template <typename... T> struct pack { static const int n = 5; int f; };\n";
        for want in [
            "static_assert (total<>() == 7, \"\");\n",
            "static_assert (sum<>::value == 0, \"\");\n",
            "static_assert (pack<>::n == 5, \"\");\n",
            // 两条空实参表的静态成员访问落在同一个表达式里。
            "static_assert (sum<>::value + pack<>::n == 5, \"\");\n",
        ] {
            let src = format!("{HEAD}{want}int main() {{ return total<>() - 7; }}\n");
            if let Err(e) = native_hir_of_src(&src) {
                panic!("空实参表必须折得出真值, 断言 {want} 应当成立: {e}");
            }
        }
        for (bad, why) in [
            ("static_assert (total<>() == 8, \"neg\");\n", "调用形 `total<>()`"),
            ("static_assert (sum<>::value == 1, \"neg\");\n", "静态成员形 `sum<>::value`"),
            ("static_assert (pack<>::n == 6, \"neg\");\n", "全局常量形 `pack<>::n`"),
            ("static_assert (sum<>::value + pack<>::n == 6, \"neg\");\n", "混合的静态成员访问"),
        ] {
            let src = format!("{HEAD}{bad}int main() {{ return 0; }}\n");
            let err = native_hir_of_src(&src).expect_err(why);
            assert!(
                err.contains("static assertion failed"),
                "{why}: 期望硬报断言失败 (静默放过=空过), 实得 {err}"
            );
        }
    }

    /// D413 第②片：mem-initializer 的**基类**那一圈也是构造请求点。
    ///
    /// 「这一格落到哪个类」那张表 (字段 `TplResolver` 里那张 `HashMap`) 修前只从 `MemberVar` 填，
    /// 于是只有构造模板的基类根本不发请求：实测三形停在
    /// `no matching function for call to 'B::B(long)' while initializing base 'B'`
    /// (`D427` 站 ③′ 那一格里「值仍欠」的那一半；逐形读数与站点同名字)。
    /// 牙按 D315 同一口径**双向**钉：接受面必须真能编（值面在夹具 J/K/L 三格逐字节对照 g++），
    /// 而反向件钉住「基类真的收不下这串实参」那句话还在 —— 单向正例等于没测，因为修法本身就是
    /// 让这一圈多问一次。
    #[test]
    fn d413b_base_mem_init_asks_the_same_ctor_judge() {
        const ACCEPT: &[(&str, &str)] = &[
            (
                "直基类",
                "struct B { long v; B(): v(0) {} template<typename T> B(const T& x): v((long)x + 2) {} };\n\
                 struct D : B { long w; D(long x) : B(x), w(x) {} };\n\
                 int main(){ D d(5L); return (int)d.v - 7; }",
            ),
            (
                "依赖基类 (`: storage(x)`, 宿主是实例化之后的那一枚)",
                "struct B { long v; B(): v(0) {} template<typename T> B(const T& x): v((long)x + 2) {} };\n\
                 template<typename storage> struct G : storage { template<typename T> G(const T& x) : storage(x) {} };\n\
                 int main(){ G<B> g(7L); return (int)g.v - 9; }",
            ),
            (
                "虚基类 (五圈门里虚基是独立的一圈)",
                "struct V { long v; V(): v(0) {} template<typename T> V(const T& x): v((long)x + 3) {} };\n\
                 struct D : virtual V { D(long x) : V(x) {} };\n\
                 int main(){ D d(8L); return (int)d.v - 11; }",
            ),
            (
                "成员那一圈没有被基类那一半牵连",
                "struct S { int v; template<typename T> S(const T& x): v((int)x) {} };\n\
                 struct H { S s; H(int x) : s(x) {} };\n\
                 int main(){ H h(9); return h.s.v - 9; }",
            ),
        ];
        for (what, src) in ACCEPT {
            if let Err(e) = native_hir_of_src(src) {
                panic!("D413②: `{what}` 一圈本是 g++ 接受的合法形, 现在被硬拒: {e}");
            }
        }
        // 反向件: 基类确实收不下这串实参 ⇒ `D427` 那句硬错必须还在。
        let err = native_hir_of_src(
            "struct B2 { long v; B2(int a, int b): v(a + b) {} };\n\
             struct D2 : B2 { D2(long x) : B2(x) {} };\n\
             int main(){ D2 d(5L); (void)d; return 0; }",
        )
        .expect_err("D413②: 基类只有二元构造时, 一元实参那一形必须硬拒");
        assert!(
            err.contains("no matching function for call to 'B2::B2(long)' while initializing base 'B2'"),
            "D413②: 反向件的判据文本丢了, 实得: {err}"
        );
    }

    /// D413 第②片的形状件：请求判据只有一份身体，问句只有四处，而那张表只有一个名字。
    ///
    /// 这一改动最容易长坏的形状是「给基类另写一份请求代码」—— 那会把 `ensure_ctor_for_init`
    /// 的三处收窄（具名类 / 实参非类 / 单子句列表）复制成第二份，此后两处各改各的。
    /// 那张表的落点改成了六处（字段 / 建表 / 成员插 / 读 / 基类两种拼写各插一次），
    /// 本件的读数按第①片落地后重测。圈数按第③片（direct-init / return 两圈 + 实参表泛化）
    /// 从四处重测成**五处**：mem-init、全局变量、`return`、局部/静态局部、逗号展开的
    /// declarator 表。
    ///
    /// `D477` 把那张表加到**七处**（委托那一格：`(本类名, 本类名) → Class(本类名)`），而
    /// 问句那一列**仍是五处** —— 本站不是新写一条请求代码，而是把缺的那半张表补上，
    /// 委托那一格走的仍是 mem-init 已有的那一个 `ensure_ctor_for_init` 位点。这两件事在
    /// 本件里分得很开：表 +1 而圈 +0，写宽了（给委托另写一圈）当场红。
    #[test]
    fn d413b_ctor_request_has_one_judge_and_five_rings() {
        let src = include_str!("native.rs");
        for (what, needle, want) in [
            ("判据的身体", concat!("fn ensure_ctor_for_", "init("), 1),
            // D1106: 第五处 = **表达式位置的函数式临时量构造** `T<Args>(a…)`
            // (赋值右侧 / 实参位置), 与声明初始化共用同一座构造需求登记。
            ("问句的圈数", concat!("self.ensure_ctor_for_", "init("), 6),
            (
                // D477: 第三个来路 —— 委托那一格 `(本类, 本类)`，表 +1 而**圈 +0**
                "那张表的落点 (字段 + 建表 + 成员插 + 委托插 + 一处读 + 基类两种拼写各一次)",
                concat!("init_target_", "tys"),
                7,
            ),
            ("旧名字必须整条改名，不许留下两份表", concat!("member_", "tys"), 0),
        ] {
            let got = src.matches(needle).count();
            assert_eq!(got, want, "D413②: {what} 应恰好 {want} 处, 实得 {got}");
        }
    }

    /// D413 第①片：基类那一格的**身份**要按实例类的真实名字问得到。
    ///
    /// 修前两形都实测红（读数写在进度文档的站点里）：基类子句是特化时表只记书写名，
    /// 代入之后的 mem-init id 查不中；实参是依赖常量子式时请求端自己拼实例名，与登记端
    /// 算出两个名字 ⇒ 候选表查空。接受面按 g++ 逐字节对照在夹具
    /// `d413_base_ring_instance_naming` 的 A~F 六格里。
    #[test]
    fn d413c_base_slot_of_an_instance_is_keyed_by_both_spellings() {
        const ACCEPT: &[(&str, &str)] = &[
            (
                "基类子句是特化 (字面量实参)、宿主是实例: `: storage(x)`",
                "struct S { long v; S(): v(0) {} template<typename T> S(const T& x): v((long)x + 2) {} };\n\
                 template<int A, int B> struct St : S { St(): S() {} template<typename T> St(const T& x); };\n\
                 template<int A, int B> template<typename T> St<A,B>::St(const T& x) : S((long)x) {}\n\
                 template<typename storage> struct G : storage { G(): storage() {} template<typename T> G(const T& x); }\n\
                 template<typename storage> template<typename T> G<storage>::G(const T& x) : storage(x) {}\n\
                 int main(){ G<St<0,1>> g(5L); return (int)g.v - 7; }",
            ),
            (
                "非类型实参是**限定名常量子式** (`wi::int_traits<T>::is_sign_extended` 那一形)",
                "struct S { long v; S(): v(0) {} template<typename T> S(const T& x): v((long)x + 2) {} };\n\
                 template<typename U> struct Tr { static const int A = 0; static const int B = 1; };\n\
                 template<int A, int B> struct St : S { St(): S() {} template<typename T> St(const T& x); }\n\
                 template<int A, int B> template<typename T> St<A,B>::St(const T& x) : S((long)x) {}\n\
                 template<typename storage> struct G : storage { G(): storage() {} template<typename T> G(const T& x); }\n\
                 template<typename storage> template<typename T> G<storage>::G(const T& x) : storage(x) {}\n\
                 int main(){ G<St<Tr<long>::A, Tr<long>::B>> g(5L); return (int)g.v - 7; }",
            ),
            (
                "同上一形，但请求点在**实例化出来的函数模板体**里 (generator 榜首那 22 枚的圈)",
                "struct S { long v; S(): v(0) {} template<typename T> S(const T& x): v((long)x + 2) {} };\n\
                 template<typename U> struct Tr { static const int A = 0; static const int B = 1; };\n\
                 template<int A, int B> struct St : S { St(): S() {} template<typename T> St(const T& x); }\n\
                 template<int A, int B> template<typename T> St<A,B>::St(const T& x) : S((long)x) {}\n\
                 template<typename storage> struct G : storage { G(): storage() {} template<typename T> G(const T& x); }\n\
                 template<typename storage> template<typename T> G<storage>::G(const T& x) : storage(x) {}\n\
                 template<typename T> long deep(const T& x) { G<St<Tr<T>::A, Tr<T>::B>> c(x); return c.v; }\n\
                 int main(){ return (int)deep<long>(5L) - 7; }",
            ),
            (
                "基类子句是类型形参、代入成特化 (q2 那形, 宿主类不是实例)",
                "struct S { long v; S(): v(0) {} template<typename T> S(const T& x): v((long)x + 2) {} };\n\
                 template<typename X> struct D : X { long o; D(const long& x) : X(x), o(3) {} };\n\
                 template<typename U> struct St : S { St(): S() {} template<typename T> St(const T& x): S((long)x) {} };\n\
                 int main(){ D<St<int>> d(5L); return (int)d.v - 7; }",
            ),
            (
                "反向件一: 基类构造收两枚实参 ⇒ 这一圈按 `args.len() != 1` 放过",
                "struct Two { long a; long b; Two(long x, long y): a(x), b(y) {} };\n\
                 struct N : Two { N(const long& x): Two(x, x + 1) {} };\n\
                 int main(){ N n(5L); return (int)n.a - 5; }",
            ),
            (
                "反向件二: 类 → 类的基类初始化 (实参推出是 `const cp&`) 不许被这一圈认领 —— \
                 越界时物化的 `cp::ctor<cp>` 会撞上它自己的拷贝构造, 实测 `redefinition of 'cp'`",
                "struct Cp { long v; Cp(): v(-1) {} Cp(const Cp& o): v(o.v + 1) {}\n\
                 template<typename T> Cp(const T& x): v((long)x * 2) {} };\n\
                 struct BH : Cp { BH(const Cp& o): Cp(o) {} };\n\
                 struct MH { Cp slot; MH(const Cp& o): slot(o) {} };\n\
                 int main(){ Cp src; src.v = 11; BH h(src); MH m(src); return (int)(h.v + m.slot.v) - 24; }",
            ),
        ];
        for (what, src) in ACCEPT {
            if let Err(e) = native_hir_of_src(src) {
                panic!("D413①: `{what}` 是 g++ 接受的合法形, 现在被硬拒: {e}");
            }
        }
    }

    /// D413 第①片的形状件：实例名只许由注册表那一条桥算，构造请求的三圈不许自己拼。
    ///
    /// 这一片踩到的正是「同一特化两条算路」：登记端走 `declared_instance_name`
    /// (规范名 + 折叠依赖常量子式)，请求端就地用 `instantiated_class_name(书写名, 未折叠
    /// 实参)` —— 实参是 `traits<T>::se` 那类常量表达式时两个名字不同，候选表查空还是
    /// **静默**的 (`ctorskip`)。形状件钉住这条桥只有一个名字、且构造那一族三圈都走它。
    #[test]
    fn d413c_instance_naming_has_one_bridge_in_the_ctor_rings() {
        let src = include_str!("native.rs");
        let body = src
            .split("fn ensure_ctor_for_init")
            .nth(1)
            .and_then(|s| s.split("fn apply_ctor_demands").next())
            .expect("D413①: 找不到构造请求判据的身体");
        let host = src
            .split("fn host_class_name")
            .nth(1)
            .and_then(|s| s.split("fn current_class_chain").next())
            .expect("D413①: 找不到宿主类换算的身体");
        for (what, text, needle, want) in [
            ("请求判据身体里不许自己拼实例名", body, "instantiated_class_name(", 0),
            ("宿主换算身体里不许自己拼实例名", host, "instantiated_class_name(", 0),
            ("宿主换算身体走注册表那条桥", host, "declared_instance_name(", 1),
            (
                "实参是类那条排除必须看穿引用",
                body,
                "peel_refs(arg_ty",
                1,
            ),
        ] {
            let got = text.matches(needle).count();
            assert_eq!(got, want, "D413①: {what} 应恰好 {want} 处, 实得 {got}");
        }
        // 请求判据那一侧的桥使用次数: **至少一处**, 而不是恰好一处。钉的是「只许有这一条
        // 拼名机制」(上面那两条 `instantiated_class_name(` == 0 才是这件事的真判据),
        // 不是「只许问一次」。`D461` 之后身体里问的是同一个问题的两个对象 ——
        // 宿主类叫什么名、以及那一枚实参叫什么名 —— 两处都走同一枚
        // `declared_instance_name`; 若哪天有人在其中一处改用 `format!("__dcc_template_…")`
        // 或 `instantiated_class_name`，上面那两条立刻红。
        assert!(
            body.matches("declared_instance_name(").count() >= 1,
            "D413①: 请求判据身体必须走注册表那条桥, 实际一次都没有"
        );
        // 基类那一格的两种拼写：书写名与代入后的注册名各插一次，这是同一问句的两个 spelling，
        // 不是两份判据 —— 少插任何一种，对应那一形就退回「不发请求」。
        // (按整行唯一文本数，不按 `for b in &c.bases` 切片 —— 那个锚点全仓库有三处。)
        for (what, needle, want) in [
            (
                "书写名那一插",
                concat!(".insert((c.name.clone(), ", "b.name.clone()), ty.clone())"),
                1,
            ),
            ("注册名那一插", concat!(".insert((c.name.clone(), i", "nst), ty)"), 1),
            (
                "注册名由那条桥算 (不是自己拼实例名)",
                concat!(
                    "let inst = self.reg.declared_",
                    "instance_name(name, args);"
                ),
                2,
            ),
        ] {
            let got = src.matches(needle).count();
            assert_eq!(got, want, "D413①: {what} 应恰好 {want} 处, 实得 {got}");
        }
    }

    /// D465: 需求表里的类型必须是**规范形**，而别名折叠只许有**一个入口**。
    ///
    /// 牙取在三处（缺一处就是自欺）：
    ///  * `request_ctor_demand` 身体里 `fold_class_alias` 恰好一处 —— 规范形的唯一来源；
    ///  * `ensure_ctor_for_init` 身体里也恰好一处，但那一问的是**宿主名**（书写名与折开名
    ///    各问一遍），不是往需求表送之前的再折一次；同一体内实参那一支必须是
    ///    `arg_tys.push(t)`（原样推入），否则去重会按两种形各问一遍 ⇒ 同一枚实体两条需求；
    ///  * 通道里不许出现第二份别名表读数（`typedefs.get(` 必须为 0，只能经
    ///    `fold_typedef` 那一份真源，`D285` 立的）。
    #[test]
    fn d465_alias_folding_has_one_canonicalization_entry() {
        let src = include_str!("native.rs");
        let request = src
            .split("fn request_ctor_demand")
            .nth(1)
            .and_then(|s| s.split("fn fold_class_alias").next())
            .expect("D465: 找不到需求登记的身体");
        let init = src
            .split("fn ensure_ctor_for_init")
            .nth(1)
            .and_then(|s| s.split("fn request_ctor_demand").next())
            .expect("D465: 找不到构造请求的身体");
        for (what, text, needle, want) in [
            ("规范形那一折只在一个入口", request, "self.fold_class_alias(", 1),
            ("宿主名那一问只折一次", init, "self.fold_class_alias(", 1),
            ("实参进表前不许自己再折", init, "arg_tys.push(t)", 1),
            ("通道里不许有第二份别名表读数", init, "typedefs.get(", 0),
            ("通道里也不许自己读 typedefs", request, "typedefs.get(", 0),
        ] {
            let got = text.matches(needle).count();
            assert_eq!(got, want, "D465: {what} 应恰好 {want} 处, 实得 {got}");
        }
        let defs = src.matches(concat!("fn fold_class_", "alias(")).count();
        assert_eq!(defs, 1, "D465: 带层折叠那一条只许有一处定义, 实得 {defs}");
    }

    /// D466 行为件：`return e;` / `S s = e;` 里 `e` 是**普通调用的结果**时，
    /// 那一圈问的必须是「返回值交进目标类」，而不是「构造一枚与被调函数同名的类」。
    ///
    /// 修前 `callee_written_type` 对任何裸名一律交回 `Class(名字)` —— [expr.type.conv]/1
    /// 那句要求的是**类型名**，函数名写在调用位就是一次普通调用 ([dcl.init]/3 的初始化式
    /// 是它的返回值)。实测 (`/tmp/d463/p3.cpp`，语料 `gcc/machmode.h:585` 那一形)：
    /// 返回圈打印 `ctorret ret=Some(Class("Ps")) expr=Call(Ident("__dcc_tplfn_operatorml_2_long"), …)`
    /// 之后一条需求都不发，而 `ctorskip host=__dcc_tplfn_operatorml_2_long` 说的是另一个
    /// 宿主 —— 目标那一问从来没进过通道 ⇒ `conversion from '…P_long' to non-scalar type
    /// '…P_short' in return`（generator 榜首 24 枚 TU 的共同首错）。
    #[test]
    fn d466_call_result_at_a_class_target_asks_about_the_target_not_the_callee() {
        const P: &str = "template <typename C> struct P { C c; P(): c(0) {}\n\
             template <typename Ca> P(const P<Ca>& o): c(o.c) {} };\n\
             template <typename C> P<C> operator*(const P<C>& a, int k) { P<C> r; r.c = a.c * k; return r; }\n\
             template <typename C> P<C> ident(const P<C>& a) { P<C> r; r.c = a.c; return r; }\n\
             typedef P<long> Pl; typedef P<short> Ps;\n";
        const ACCEPT: &[(&str, &str)] = &[
            (
                "return 一枚重载运算符的积（**类右值**交进别名写的另一枚类）",
                "Ps make(const Pl& a) { return a * 8; }\n\
                 int main(){ Pl x; x.c = 7; return (int)make(x).c - 56; }",
            ),
            (
                "同一条轴落在声明位：普通调用的结果是另一枚类",
                "Ps from_call(const Pl& a) { Pl t = ident(a); Ps s = t * 2; return s; }\n\
                 int main(){ Pl x; x.c = 3; return (int)from_call(x).c - 6; }",
            ),
            (
                "callee 是**类型名**时函数式记法照旧成立（本站判据不许误伤）",
                "struct Q { int v; Q():v(0){} explicit Q(int n):v(n){} };\n\
                 int main(){ Q a = Q(4); Q b = a; return b.v - 4; }",
            ),
            (
                "非模板类单独一枚 `OC(const tag&)`：右值必须交得进去（(B) 那一格的隔离件）",
                "struct tag {};\nstruct OC { int v; OC():v(0){} OC(const tag& t):v(1){} };\n\
                 int main(){ OC n = tag(); return n.v - 1; }",
            ),
        ];
        for (what, body) in ACCEPT {
            let src = format!("{P}{body}");
            if let Err(e) = native_hir_of_src(&src) {
                panic!("D466: `{what}` 是 g++ 接受的合法形, 现在被硬拒: {e}");
            }
        }
        // 反向件：目标类**没有**可行的转换构造时仍必须硬拒。新补的那一格只认
        // `const 另类类 &`（见 sema 侧同名判据），把这条线钉住才不是「放宽成一律收」。
        for (what, src, needle) in [
            (
                "只有 `noconv(int)`，接不住一枚 `tag` 右值",
                "struct tag {};\nstruct noconv { int v; noconv():v(0){} noconv(int n):v(n){} };\n\
                 int main(){ noconv n = tag(); return n.v; }",
                "non-scalar type",
            ),
            (
                "只有 `noconv(const other&)` 而 other 与源不同名",
                "struct tag {};\nstruct other {};\nstruct noconv { int v; noconv():v(0){}\n\
                 noconv(const other& o):v(1){} };\nint main(){ noconv n = tag(); return n.v; }",
                "non-scalar type",
            ),
        ] {
            match native_hir_of_src(src) {
                Err(e) => assert!(
                    e.contains(needle),
                    "D466: `{what}` 的拒绝要说清是「交不进非纯量目标」: {e}"
                ),
                Ok(()) => panic!("D466: `{what}` 没有可行转换构造, 必须硬拒而不是按位拷贝"),
            }
        }
    }

    /// D466 形状件：「callee 到底是不是类型名」这一问只许有一处判据，且它只**汇总**
    /// 既有的三张表，不建第四张。
    ///
    /// 这条问句此前散在 `ctor_request_of` 里（谁调用构造请求判据谁就自己猜一次类型），
    /// 而函数名/类名在同一个声明域里不可能同名（重新定义），所以「已知函数」这一条否定
    /// 判据就是完整的一句 —— 再补一份正面「是类型」表只会多出第二份漂移的口径。
    #[test]
    fn d466_callee_type_name_question_has_one_source_reading_three_tables() {
        let src = include_str!("native.rs");
        let callee = src
            .split("fn callee_written_type")
            .nth(1)
            .and_then(|s| s.split("fn callee_names_a_fn").next())
            .expect("D466: 找不到 callee 类型书写的身体");
        let judge = src
            .split("fn callee_names_a_fn")
            .nth(1)
            .and_then(|s| s.split("fn apply_ctor_demands").next())
            .expect("D466: 找不到函数名判据的身体");
        let request = src
            .split("fn ctor_request_of")
            .nth(1)
            .and_then(|s| s.split("fn callee_written_type").next())
            .expect("D466: 找不到构造请求形状的身体");
        for (what, text, needle, want) in [
            // 裸名与显式实参表两支共用同一条问句 (f<int>(x) 与 make(x) 是同一件事)
            ("类型书写那一支问函数名的次数", callee, "self.callee_names_a_fn(", 2),
            ("判据本体只认实例名前缀一次", judge, "__dcc_tplfn_", 1),
            ("判据不建第四张表", judge, ".insert(", 0),
            ("判据不读别名/类型表", judge, "typedefs.get(", 0),
            ("请求形状里不许自己拼函数名判据", request, "starts_with(\"__dcc_tplfn", 0),
            ("请求形状只问一次 callee", request, "self.callee_written_type(", 1),
        ] {
            let got = text.matches(needle).count();
            assert_eq!(got, want, "D466: {what} 应恰好 {want} 处, 实得 {got}");
        }
        for (what, needle) in [
            ("非模板函数名那张表", "plain_fns.contains("),
            ("函数模板那张表", "only_fn_templates_named("),
        ] {
            let got = judge.matches(needle).count();
            assert!(got >= 1, "D466: {what} 必须被这条判据读到, 实得 {got}");
        }
        let defs = src.matches(concat!("fn callee_written_", "type(")).count();
        assert_eq!(defs, 1, "D466: callee 类型书写那一条只许有一处定义, 实得 {defs}");
    }

    /// D499 形状件：构造需求在**结算那一趟**折一次，只折一次，且交回注册表那一份真源。
    ///
    /// 钉的这一格是本站量到的**既存**回归：委托 mem-init 的 tag 写成成员别名时，需求是在
    /// 头段实例 (`fullness<n1>`) 还不在场的登记时刻记下的，表里因此带着一条未折开的
    /// `TplMember` 链；`deduce_for_ctor` 按类型身份比 ⇒ 比不出 tag ⇒ catch-all 被选中 ⇒
    /// 委托链每轮变长（实测 `d480_delegating_ctor_tag_from_member_alias` 一枚夹具独占
    /// 1802 条 `ctorapply`，撞在 `runaway instantiation: …::ctor` 的宽度闸上）。
    /// 结算本来就排在全部实例产出之后（D413 那条纪律），所以「到这一格再折」是唯一与
    /// 现有次序自洽的落点。反面形状各钉一种会复发的坏法：
    ///   * 自己走链 = 第二份折叠口径（与 `fold_arg` 必然漂移）；
    ///   * 顺带去 instantiate 头段 = 把新增实体喂进正在跑的不动点（本站试过预先交出引用点
    ///     那一形，语料 `genattr` 一族从秒级报错变 >300 s 不收敛，已整段撤回）；
    ///   * 在登记侧折 = 回到「头段还不在场」的那一刻，读数与修前逐字相同。
    #[test]
    fn d499_ctor_demands_are_folded_once_at_the_settlement_pass() {
        let src = include_str!("native.rs");
        let apply = src
            .split("fn apply_ctor_demand(")
            .nth(1)
            .and_then(|s| s.split("fn demand_ctors_of_param_classes").next())
            .expect("D499: 找不到结算一轮的身体");
        let register = src
            .split("fn request_ctor_demand")
            .nth(1)
            .and_then(|s| s.split(concat!("fn apply_ctor_", "demands(")).next())
            .expect("D499: 找不到需求登记那一圈的身体");
        for (what, text, needle, want) in [
            // 结算那一趟折一次
            ("结算轮只问一次注册表那份折叠", apply, "self.reg.fold_args(", 1),
            // 不自己走链、不自己折常量
            ("结算轮不自己走链", apply, "resolve_type_chain(", 0),
            ("结算轮不自己实例化头段", apply, "instantiate_class(", 0),
            // 登记侧不许跟着再折一次需求实参：那一刻头段可能根本还不在场
            // （那一圈自己只在**形参类型**上问一次 `fold_args`，与本条不同题）
            ("需求表只在一处写入", register, "self.ctor_demands.push(", 1),
            ("登记侧不许再折一次需求实参", register, "let folded: Vec<MangleType> = self.reg.fold_args", 0),
            // 折叠只在入口做一次，后面各圈读同一份
            ("结算轮把折好的那份交下去，只交一次", apply, "ensure_ctor_instance(", 1),
            ("下问那一圈读的也是同一份", apply, "demand_ctors_of_param_classes(", 1),
        ] {
            let got = text.matches(needle).count();
            assert_eq!(got, want, "D499: {what} 应恰好 {want} 处, 实得 {got}");
        }
    }

    /// D469 的形状件：「沿形参类型往下问一层」这一问只有一个落点、一条单独队列、
    /// **结构上一层深**，并且它只登记需求、不做任何决议。
    ///
    /// 每条针脚都对着一种会复发的坏形状：下问落点若散到调用点那一圈，`D374` 那条转换轴与
    /// 本条就成了两份算路；深队列若复用浅队列，`A→B→A` 那类形参环会在不动点里无限增殖
    /// （`D321` 立的「无界申请 = 整机 OOM」）；下问若自己折叠或自己决议，别名与候选就各有
    /// 两份口径；`arg_names_class` 若从「不许猜」滑到「大概能转」，非法程序会被静默收下
    /// （`D467` 那两条假阳性正是这一族）。
    #[test]
    fn d469_the_param_class_question_has_one_site_one_queue_and_depth_one() {
        let src = include_str!("native.rs");
        let apply = src
            .split(concat!("fn apply_ctor_", "demand("))
            .nth(1)
            .and_then(|s| s.split("fn demand_ctors_of_param_classes").next())
            .expect("D469: 找不到结算一轮的身体");
        let descend = src
            .split("fn demand_ctors_of_param_classes")
            .nth(1)
            .and_then(|s| s.split("fn push_ctor_param_demand").next())
            .expect("D469: 找不到下问那一圈的身体");
        let push = src
            .split("fn push_ctor_param_demand")
            .nth(1)
            .and_then(|s| s.split("fn inject_ctor_member").next())
            .expect("D469: 找不到深队列入口的身体");
        let param_target = src
            .split("fn ctor_param_class_target")
            .nth(1)
            .and_then(|s| s.split("fn arg_names_class").next())
            .expect("D469: 找不到形参类目标判据的身体");
        for (what, text, needle, want) in [
            // 落点唯一：只有结算那一轮的「无候选」支会下问，且只问一次
            ("结算轮只在一处下问", apply, "self.demand_ctors_of_param_classes(", 1),
            ("结算轮的深度只由 may_descend 判", apply, "may_descend", 3),
            ("下问那一圈不许自己再下问 (深度=一层)", descend, "self.demand_ctors_of_param_classes(", 0),
            // 两条队列各走各的入口：浅队列的规范形入口不被下问复用, 也不被它绕开
            ("下问不推浅队列", descend, "self.ctor_demands.push(", 0),
            ("下问不推浅队列的入口", descend, "request_ctor_demand(", 0),
            ("下问只走深队列那一个入口", descend, "self.push_ctor_param_demand(", 1),
            ("深队列的写入点只有一处", push, "ctor_param_demands.push(", 1),
            ("深队列也只在自己的入口折一次别名", push, "self.fold_class_alias(", 1),
            // 只登记需求, 不决议: 形参表按元数配对, 候选仍由注册表/ sema 判
            ("下问按 [class]/2 只发一次实例请求", descend, "self.instantiate_class_ref(", 1),
            ("下问读那张形参表只有一处", descend, "class_ctor_params.get(", 1),
            ("下问只问一次形参类目标", descend, "ctor_param_class_target(", 1),
            ("下问只问一次「源已点名该类」", descend, "arg_names_class(", 1),
            // 指针形参不是类目标 (剥指针就是把 `S *` 读成 `S`)
            ("形参类目标判据不剥指针", param_target, "MangleType::Pointer", 0),
        ] {
            let got = text.matches(needle).count();
            assert_eq!(got, want, "D469: {what} 应恰好 {want} 处, 实得 {got}");
        }
        for (what, needle, want) in [
            ("那张形参表的写入点只有一处 (index_class)", concat!("class_ctor_params", ".entry("), 1),
            ("形参类目标那一条只有一处定义", concat!("fn ctor_param_class_", "target("), 1),
            ("「源已点名该类」那一条只有一处定义", concat!("fn arg_names_", "class("), 1),
        ] {
            let got = src.matches(needle).count();
            assert_eq!(got, want, "D469: {what} 应恰好 {want} 处, 实得 {got}");
        }
    }

    /// D499 的判据单件：成员模板构造的 mem-init 里那枚限定类型 id **折得开**，
    /// 而链上根本没有的那一成员照旧**硬拒**（新补的那一手不许把「实例还没建」与
    /// 「链上没这个名字」一起放行）。
    #[test]
    fn d499_qualified_type_id_in_a_member_template_ctor_folds_or_refuses() {
        let hdr = "\
            template<typename C> struct traits {\n\
              template<typename Arg> struct init_cast { using type = C; };\n\
            };\n";
        let ok = format!(
            "{}\
            template<typename C> struct Q {{ C v;\n\
              template<typename Arg> Q (Arg a) : v (typename traits<C>::template init_cast<Arg>::type (a)) {{}}\n\
            }};\n\
            int main () {{ Q<int> q (7); return q.v; }}\n",
            hdr
        );
        native_hir_of_src(&ok).expect("D499: 成员模板构造 mem-init 里那枚链必须折得开");

        let missing = format!(
            "{}\
            template<typename C> struct Q {{ C v;\n\
              template<typename Arg> Q (Arg a) : v (typename traits<C>::template init_cast<Arg>::nope (a)) {{}}\n\
            }};\n\
            int main () {{ Q<int> q (7); return q.v; }}\n",
            hdr
        );
        let err = native_hir_of_src(&missing)
            .expect_err("D499: 链上根本没有那一枚成员时不许静默放行 (实例已建 ≠ 名字存在)");
        assert!(
            err.contains("nope") || err.contains("type-id"),
            "D499: 拒绝要指名那条链, 实得: {err}"
        );
    }

    /// D470 形状件：`T x = U(a);` 那一形要问**两条**构造需求，而「多问一条」最容易长成
    /// 「在每个交付位点各补一份」—— 本件钉住的是**书写面**：
    ///   * 读那一句只有一份身体（`ctor_request_of`），它交回**清单**；入口只走一次清单
    ///     （`ensure_ctor_for_init` 里 `register_ctor_request` 恰好一处），每条需求的
    ///     实参类型/宿主名/拷贝轴也只有一份（拆出来的那一圈）；
    ///   * 第二条需求只有**一个**书写点 (`out.push(`)，且「是不是同一枚类」只按
    ///     折开别名之后的类型问 (`self.fold_class_alias(` 两处 = 目标 + callee，同一份
    ///     真源)，不许在名字上自己拼（`starts_with` 必须为 0，`declared_instance_name`
    ///     也不在这一圈 —— 宿主名换算仍归 `host_class_name` 那一条桥）；
    ///   * 推导那一侧（同站第二条根）只有一处名字守卫：`collect_bindings` 的
    ///     模板↔模板那一臂必须带 `strip_global_qual` 等式，且那条换算只有一处定义。
    #[test]
    fn d470_both_constructions_of_a_functional_cast_are_written_at_one_site_each() {
        let src = include_str!("native.rs");
        let entry = src
            .split("fn ensure_ctor_for_init")
            .nth(1)
            .and_then(|s| s.split("fn register_ctor_request").next())
            .expect("D470: 找不到构造请求入口的身体");
        let ring = src
            .split("fn register_ctor_request")
            .nth(1)
            .and_then(|s| s.split("fn request_ctor_demand").next())
            .expect("D470: 找不到单条需求那一圈的身体");
        let request = src
            .split("fn ctor_request_of")
            .nth(1)
            .and_then(|s| s.split("fn callee_written_type").next())
            .expect("D470: 找不到读构造那一句的身体");
        for (what, text, needle, want) in [
            // 入口只走清单一次，也不自己读形状第二遍
            ("入口只问一次形状", entry, "self.ctor_request_of(", 1),
            ("入口对每条需求各走一圈", entry, "self.register_ctor_request(", 1),
            // 单条那一圈不另建需求表、不另折别名
            ("那一圈只经一个入口登记", ring, "self.request_ctor_demand(", 1),
            ("那一圈只问一次宿主换算", ring, "self.host_class_name(", 1),
            ("那一圈的实参折别名只有一处", ring, "self.fold_class_alias(", 1),
            // 第二条需求一个书写点；同类判据只看折开别名之后的类型
            ("外层那一问只有一个书写点", request, "out.push(", 1),
            ("同类判据两侧各折一次 (不多不少)", request, "self.fold_class_alias(", 2),
            ("同类判据不拼名字", request, "starts_with(", 0),
            ("同类判据不自己算实例名", request, "declared_instance_name(", 0),
            ("callee 那一问仍只有一处", request, "self.callee_written_type(", 1),
        ] {
            let got = text.matches(needle).count();
            assert_eq!(got, want, "D470: {what} 应恰好 {want} 处, 实得 {got}");
        }
        for (what, needle, want) in [
            ("读构造那一句只有一处定义", concat!("fn ctor_request_", "of<"), 1),
            ("单条需求那一圈只有一处定义", concat!("fn register_ctor_", "request("), 1),
            ("清单入口只有一处定义", concat!("fn ensure_ctor_for_", "init("), 1),
        ] {
            let got = src.matches(needle).count();
            assert_eq!(got, want, "D470: {what} 应恰好 {want} 处, 实得 {got}");
        }
        let tpl = include_str!("template.rs");
        let zip = tpl
            .split("fn collect_bindings")
            .nth(1)
            .and_then(|s| s.split(concat!("fn bind_", "pack(")).next())
            .expect("D470: 找不到推导那张表的身体");
        for (what, text, needle, want) in [
            ("模板↔模板那一臂的名字守卫只有一处", zip, "strip_global_qual(pn) == strip_global_qual(an)", 1),
            ("名字守卫不许退成恒真", zip, "if true =>", 0),
            ("那张表里折算只经那一条换算", zip, "strip_global_qual(", 2),
        ] {
            let got = text.matches(needle).count();
            assert_eq!(got, want, "D470: {what} 应恰好 {want} 处, 实得 {got}");
        }
        let defs = tpl.matches(concat!("fn strip_global_", "qual(")).count();
        assert_eq!(defs, 1, "D470: 「同一枚模板」那条名字换算只许有一处定义, 实得 {defs}");
    }

    /// D475 的形状件：**一条构造需求只有一圈**，调用实参那一轴也必须走它。
    ///
    /// 本站的修法不是在 `request_call_arg_ctor_conversions` 里补一份拷贝轴排除，而是把
    /// 那一圈接进 [`register_ctor_request`]。之所以要钉住书写面：从前那一圈自己算
    /// `host_class_name` + 自己 `request_ctor_demand`（**绕过**拷贝轴排除），而它跳过的
    /// 判据是「实参是不是类」—— 两条合起来正好是「一条判据两份、其中一份是错的」。
    /// 只在调用位补那一形（第一版就是这么写的）会把这份分叉留在树里：实测把排除面退成
    /// 「实参是类 ⇒ 一律跳过」时语料首错从榜首那 18 枚一句换到 `subreg_lsb_1`
    /// (`gcc/rtl.h:2461`)，而把开火面直接放宽又不补排除 ⇒
    /// `ctorapply host=cp args=[Class("cp")]` + `ctorinst cp::ctor idx=0`
    /// （给 catch-all 成员模板静默物化一枚**模板拷贝构造**，`D464` 立判据要挡的事）。
    ///
    /// 因此这里钉四件事：那一圈**不**持有任何一份登记侧的判据（宿主换算 / 落位请求 /
    /// 需求表入口 / 别名折叠各 0 处），只留**一处**委托；「实参是类 ⇒ 跳过」那条形状判据
    /// 整个从书写面消失（`peel_refs(aty` 为 0）；拷贝轴那一句读数全文只有一处（排除面
    /// 只有一份）；共用那一圈与需求表入口各自只有一处定义。
    #[test]
    fn d475_call_argument_axis_shares_the_one_ctor_demand_ring() {
        let src = include_str!("native.rs");
        let call = src
            .split("fn request_call_arg_ctor_conversions")
            .nth(1)
            .and_then(|s| s.split("fn ctor_request_of").next())
            .expect("D475: 找不到调用实参那一圈的身体");
        for (what, needle, want) in [
            // 那一圈只经一条路登记：委托给共用那一圈，恰好一处
            ("调用实参那一圈委托一次", "self.register_ctor_request(", 1),
            // 登记侧的四份判据一份都不许留在这里
            ("不自己算宿主名", "self.host_class_name(", 0),
            ("不自己请求落位", "self.instantiate_class_ref(", 0),
            ("不直接写需求表", "self.request_ctor_demand(", 0),
            ("不自己折别名", "self.fold_class_alias(", 0),
            // 「实参是不是类」那条形状判据整条消失（本站换掉的就是它）
            ("不再按实参的形状排除", "peel_refs(aty", 0),
            ("不再举 Class/Template 的形状", "MangleType::TplMember { .. }", 0),
        ] {
            let got = call.matches(needle).count();
            assert_eq!(got, want, "D475: {what} 应恰好 {want} 处, 实得 {got}");
        }
        // 拷贝轴那条排除面全文只有一份（两圈共用，不在调用位复写第二遍）。
        // 计数用 `concat!` 拆开： needles 写成一整串时本测试自己的文本会被数进去。
        let excl = src.matches(concat!("[tpl] ctorwhy why=", "copy_axis")).count();
        assert_eq!(excl, 1, "D475: 拷贝轴排除只许有一处, 实得 {excl}");
        for (what, needle, want) in [
            ("单条需求那一圈只有一处定义", concat!("fn register_ctor_", "request("), 1),
            ("需求表入口只有一处定义", concat!("fn request_ctor_", "demand("), 1),
            ("调用实参那一圈只有一处定义", concat!("fn request_call_arg_ctor_", "conversions("), 1),
        ] {
            let got = src.matches(needle).count();
            assert_eq!(got, want, "D475: {what} 应恰好 {want} 处, 实得 {got}");
        }
    }

    /// D468 的形状件：构造点那一次类请求**不许自带第二条落位规则**。
    ///
    /// 本站先补的是「上界」（把请求按宿主类的顶层下标压早），实测这条上界在语料上
    /// **有害**：`generic_wide_int<T>` 以它的实参 `T` 为**基类**，把实例拉到
    /// `class wide_int_storage` 之前就让基类那一问先于定义，23 枚 TU 的首错换成
    /// `base class 'wide_int_storage' is incomplete`；撤掉上界后同一族 TU 的首错前进到
    /// `conversion from '…std_pair…' to non-scalar type '…poly_int_n1_t_generic_wide_int…'
    /// in return (使用点: to_poly_wide)`（34 枚 TU：通过 8 / 失败 26 / 不收敛 1，LINKGAP 0）。
    /// 落位的唯一真源是 [`Self::inst_point`]（模板定义锚点那条下界）+ `caps`（使用点上界），
    /// 构造点只发请求；「体该在哪一格检查」那一问归 sema（见 `D468` 台账）。
    #[test]
    fn d468_the_construction_point_class_request_lands_by_one_rule_only() {
        let src = include_str!("native.rs");
        let init = src
            .split("fn ensure_ctor_for_init")
            .nth(1)
            .and_then(|s| s.split("fn request_ctor_demand").next())
            .expect("D468: 找不到构造请求的身体");
        for (what, text, needle, want) in [
            ("构造点只问一次类实例化", init, "self.instantiate_class_ref(", 1),
            ("构造点不许改当前落位下标", init, "self.point.top", 0),
            ("构造点不许读宿主类下标那张表", init, concat!("class_", "tops"), 0),
            ("构造点不许自己记落位上界", init, "self.caps.push(", 0),
        ] {
            let got = text.matches(needle).count();
            assert_eq!(got, want, "D468: {what} 应恰好 {want} 处, 实得 {got}");
        }
        for (what, needle, want) in [
            ("宿主类下标那张表整份文件都不许再存在", concat!("class_", "tops"), 0),
            ("那一台上界仪器也随之撤掉", concat!("ctor", "cap"), 0),
        ] {
            let got = src.matches(needle).count();
            assert_eq!(got, want, "D468: {what} 应恰好 {want} 处, 实得 {got}");
        }
    }


    /// D413 第③片：带括号的直接初始化、`new`、`return` 三圈也要问那一句构造判据，
    /// 而问句本身要能收下**两枚以上实参**。
    ///
    /// 修前实测（`/tmp/d413b/probe/`，逐形与 g++ 比**值**）：`= e` / `= {e}` 两形问得到，
    /// 而 `S s(4);`、`S s(x);`、`S s{x};`、`S s = S(4);`、`new S(x)`、`return 4;`、
    /// `return S(x);` 七形**连请求都不发**；最后那一形最坏 —— rc=0 交 `0`（g++ `12`）。
    /// 两枚实参的构造此前整族物化不出来：需求清单每一位只有一个类型，mem-init 那一圈还写着
    /// 「实参不是一枚就跳过」。
    #[test]
    fn d413d_direct_init_new_and_return_rings_ask_the_same_ctor_judge() {
        const TEMPLATE: &str =
            "struct S { long v; S(): v(0) {} template<typename T> S(const T& x): v((long)x + 3) {} };\n";
        const TWO: &str = "struct S2 { long v; S2(): v(0) {}\n\
             template<typename A, typename B> S2(const A& a, const B& b): v((long)a + 2 * (long)b) {} };\n";
        const ACCEPT: &[(&str, &str)] = &[
            ("直接初始化（字面量实参）", "int main(){ S s(4); return (int)s.v - 7; }"),
            ("直接初始化（变量实参）", "int main(){ long x = 9; S s(x); return (int)s.v - 12; }"),
            ("直接列表初始化", "int main(){ long x = 9; S s{x}; return (int)s.v - 12; }"),
            ("拷贝初始化，源是函数式转换", "int main(){ long x = 9; S s = S(x); return (int)s.v - 12; }"),
            ("new-expression", "int main(){ long x = 9; S* p = new S(x); long r = p->v; delete p; return (int)r - 12; }"),
            ("return 一枚标量", "S g(long x) { return x; }\nint main(){ return (int)g(4L).v - 7; }"),
            ("return 函数式转换（修前 rc=0 交 0）", "S g(long x) { return S(x); }\nint main(){ return (int)g(9L).v - 12; }"),
            ("两枚实参的直接初始化", "int main(){ S2 s(4, 5); return (int)s.v - 14; }"),
            ("两枚子句的直接列表初始化", "int main(){ S2 s{4, 5}; return (int)s.v - 14; }"),
            ("两枚实参的 mem-initializer（直基类）", "struct D : S2 { D(long x) : S2(x, 3) {} };\nint main(){ D d(4L); return (int)d.v - 10; }"),
            ("两枚实参的 return", "S2 mk(long x) { return S2(x, 3); }\nint main(){ return (int)mk(4L).v - 10; }"),
            ("callee 是普通函数的返回值仍是拷贝轴", "struct P { long v; P(): v(0) {} P(const long& x): v(x * 3) {} };\n\
             P make_p() { P p; p.v = 7; return p; }\nint main(){ P n = make_p(); return (int)n.v - 7; }"),
        ];
        for (what, rest) in ACCEPT {
            let src = format!("{TEMPLATE}{TWO}{rest}");
            if let Err(e) = native_hir_of_src(&src) {
                panic!("D413③: `{what}` 是 g++ 接受的合法形, 现在被硬拒: {e}");
            }
        }
    }

    /// D413 第③片的形状件：一次构造只读一次，四种书写只是同一件事的四种拼法。
    ///
    /// 这一片最容易长坏成「每种书写各加一段代码」—— 那样 `= e` 那一支与新增的三支会各持一份
    /// 「实参是类 ⇒ 放过」「宿主换算」的判据。形状件钉住：读构造那一句只有一份身体，
    /// `new` / 花括号 / 函数式转换各自只在该身体里出现一次，而 `return` 那一圈的**目标类型**
    /// 只有一个来源（`cur_ret_ty`），不在语句端另拼一份。
    #[test]
    fn d413d_the_construction_is_read_once_for_every_spelling() {
        let src = include_str!("native.rs");
        let body = src
            .split("fn ctor_request_of")
            .nth(1)
            .and_then(|s| s.split("fn callee_written_type").next())
            .expect("D413③: 找不到读构造那一句的身体");
        for (what, needle, want) in [
            ("花括号那一支只在一处", "CppExpr::TypedInitList", 1),
            ("`new` 那一支只在一处", "CppExpr::New(", 1),
            ("函数式转换那一支只在一处", "callee_written_type(", 1),
        ] {
            let got = body.matches(needle).count();
            assert_eq!(got, want, "D413③: {what} 应恰好 {want} 处, 实得 {got}");
        }
        for (what, needle, want) in [
            (
                "单枚初始化式的那几圈共用一个入口口径",
                concat!("std::slice::from_ref", "(e)"),
                4,
            ),
            // `D466` 的返回圈仪器 (`ctorret`) 在这一位多加了一枚读数，仍在那**同一圈**里：
            // 「目标类型只有一个来路」这条断言数的是来路，不是打印次数 —— 来路仍是
            // `CppStmt::Return` 那一处对返回类型的 `match`。（本行注释不许写出那个字段名：
            // 断言数的是整份文件，注释自己也算一枚 —— `D413③` 用拆词正是为了躲这一手。）
            ("`return` 的目标类型只有一个来路", concat!("cur_ret", "_ty"), 14),
        ] {
            let got = src.matches(needle).count();
            assert_eq!(got, want, "D413③: {what} 应恰好 {want} 处, 实得 {got}");
        }
    }

    /// D1078 [basic.lookup.qual]/1: **命名空间**限定的函数模板调用, 候选的身份就是
    /// **限定名** (`ns1::pick`), 不是短名 (`pick`)。
    ///
    /// 修前这一路一律取短名, 再靠 `canonical_name` 反查短名: 短名在**多个**命名空间
    /// 都有同名模板时 (本夹具: `ns1::pick` 与 `ns2::pick`), 那座反查按 D268 的
    /// 「跨命名空间同名不猜」返回短名本身 ⇒ 候选集空 ⇒ 调用点不被单态化 ⇒ 模板名原样
    /// 留给 sema 的限定名查找 (那里只认 Function/Variable 符号) ⇒
    /// `'pick' not found in qualified name`。
    ///
    /// 实测 GCC `gcc/text-art/table.h:65` 的 `std::max` 就是这一形 (本 TU 里
    /// `std::max` 与 `gcc/innt.h` 的 `wi::max` 并存)。
    #[test]
    fn d1078_namespace_qualified_template_call_uses_the_qualified_name() {
        let src = "namespace ns1 { template <typename T> int pick (T a) { return 1; } }\n\
                   namespace ns2 { template <typename T> int pick (T a) { return 2; } }\n\
                   int use_it () { return ns1::pick (3); }\n";
        let names = native_fn_names_of_src(src)
            .expect("限定名已经指明了命名空间 ⇒ 不该被短名的跨命名空间歧义挡掉");
        assert!(
            names.iter().any(|n| n.contains("ns1_pick")),
            "`ns1::pick` 必须按**限定名**单态化, 实得: {names:?}"
        );
    }

    /// D1078 反向件: 限定名指**另一枚**同名模板时, 必须选那一枚 —— 短名反查在歧义下
    /// 弃答是对的, 但那枚「限定名给出的身份」不能被顺带换成别处的同名模板。
    #[test]
    fn d1078_qualified_name_picks_that_namespace_s_template() {
        let src = "namespace ns1 { template <typename T> int pick (T a) { return 1; } }\n\
                   namespace ns2 { template <typename T> int pick (T a) { return 2; } }\n\
                   int use_it () { return ns2::pick (3); }\n";
        let names = native_fn_names_of_src(src).expect("`ns2::pick` 同样该按限定名单态化");
        assert!(
            names.iter().any(|n| n.contains("ns2_pick")),
            "`ns2::pick` 必须按**限定名**单态化, 实得: {names:?}"
        );
        assert!(
            !names.iter().any(|n| n.contains("ns1_pick")),
            "本 TU 只调用了 `ns2::pick` ⇒ 不该凭空多出 `ns1::pick` 的实例, 实得: {names:?}"
        );
    }

    /// D1077 [dcl.type.cv]/1 + [expr.ref]/1: **普通对象**的名字 (局部 / 形参 / 数据
    /// 成员) 的 cv 判得出来 —— 它的 cv 就是声明上的 cv。
    ///
    /// 缺这一格的后果不是「答不出」而是**整条链断掉**: `std::vector<T>` 的
    /// `operator[]` 有 const / 非 const 两版 ([over.match.oper]/3.2), 返回类型不同
    /// (`T&` vs `const T&`); 对象的 cv 判不出时 [`member_operator_ret`] 按
    /// 「候选全等才答」弃答 ⇒ 类类型的下标推不出元素类型 ⇒ 模板实参推导静默跳过 ⇒
    /// 调用点原样留给 sema ⇒ `'max' not found in qualified name`。
    ///
    /// 实测 GCC `gcc/text-art/table.h:65`:
    /// `m_requirements[idx] = std::max (m_requirements[idx], amount);` ——
    /// `m_requirements` 是 `std::vector<int>` 数据成员。
    #[test]
    fn d1077_object_cv_is_visible_so_subscript_element_type_is_inferable() {
        let src = "namespace std {\n\
                     template <typename T> const T &max (const T &a, const T &b) { return a < b ? b : a; }\n\
                     }\n\
                     template <typename T> struct vec {\n\
                       T *data;\n\
                       T &operator [] (int i) { return data[i]; }\n\
                       const T &operator [] (int i) const { return data[i]; }\n\
                     };\n\
                     struct holder {\n\
                       vec<int> v;\n\
                       int pick (int x) { return std::max (v[0], x); }\n\
                     };\n\
                     int main () { holder h; return h.pick (1); }\n";
        let names = native_fn_names_of_src(src)
            .expect("数据成员上的 cv 判得出 ⇒ 下标元素类型推得出 ⇒ `std::max` 该被单态化");
        assert!(
            names.iter().any(|n| n.contains("max")),
            "`std::max` 必须被单态化, 实得: {names:?}"
        );
    }

    /// D1077 反向件: **const** 数据成员的下标必须落到 const 版 `operator[]` ——
    /// 判据是「对象的 cv」而不是「随便挑一个版」。
    ///
    /// 元素类型因此是 `const int` 而非 `int`; 这正是「cv 答不出就弃答」的原因 ——
    /// 猜一边就是静默错类型 ([temp.deduct.call]/1: `T&` 形参遇到 `const int` 左值
    /// 推得 `T = const int`, 与 `int` 不是同一枚特化)。
    #[test]
    fn d1077_const_data_member_subscript_uses_the_const_overload() {
        let src = "template <typename T> struct vec {\n\
                       T *data;\n\
                       T &operator [] (int i) { return data[i]; }\n\
                       const T &operator [] (int i) const { return data[i]; }\n\
                     };\n\
                     struct holder {\n\
                       const vec<int> v;\n\
                       int pick () { return v[0]; }\n\
                     };\n\
                     int main () { holder h; return h.pick (); }\n";
        native_hir_of_src(src).expect("const 成员的下标该走 const 版 `operator[]`, 不该报错");
    }

    /// D1079 [temp.type]/1: 同一个类型的两种书写 (裸名 `S` / 限定名 `ns::S`) 必须落到
    /// **同一枚**实例类上 —— 成员查找那一侧按书写形态算实例名, 登记那一侧按规范形态
    /// (裸名归一到唯一的命名空间限定名, D204) 铸, 两边对不上时整条成员链断掉。
    ///
    /// 修法: 登记端把「书写形态的实例键 → 铸出的实例类名」记在
    /// [`TplEnv::inst_owner`] 上, 查找端算出的那一枚查不到时按这张表改用登记端那一枚。
    ///
    /// 这一支是**不回归**的护栏: 裸名 `S` 写在 `namespace ns` 内、限定名 `ns::S` 写在
    /// 外头, 两者必须指向同一枚实例 (`__dcc_template_box_ns_S`), 且那枚实例的成员体
    /// 照样构建、照样可查。真正把「两种书写」区分开的回归断言在下一条形状件里 ——
    /// 判据 (桥只有一座) 用形状钉, 不用行为钉。
    #[test]
    fn d1079_instance_name_is_shared_by_both_spellings_of_the_type() {
        let src = "namespace ns {\n\
                     struct S { int v; };\n\
                   }\n\
                   template <typename T> struct box { T v; T get () { return v; } };\n\
                   namespace ns {\n\
                     struct holder { box<S> b; int get () { return b.get ().v; } };\n\
                   }\n\
                   int use_it (ns::S s) { ns::holder h; h.b.v = s; return h.get (); }\n";
        let names = native_fn_names_of_src(src)
            .expect("限定名与裸名指向同一个类型 ⇒ 成员查找不该断链");
        assert!(
            names.iter().any(|n| n.contains("box")),
            "`box<ns::S>` 必须被单态化并可查成员, 实得: {names:?}"
        );
    }

    /// D1079 形状件: 查找端与登记端之间只许有**一座**桥 (`TplEnv::inst_owner`) ——
    /// 两边各写一份拼装规则, 迟早漂移成两枚实例名。
    #[test]
    fn d1079_instance_owner_bridge_has_one_site() {
        let src = include_str!("native.rs");
        assert_eq!(
            src.matches(concat!("inst_owner", ".insert(")).count(),
            1,
            "D1079: 「书写形态实例键 → 实例类名」的落账只许一处 (登记端)"
        );
        assert_eq!(
            src.matches(concat!("env.inst_owner", ".get(")).count(),
            1,
            "D1079: 那张表的读取只许一处 (查找端)"
        );
    }

    /// D1106: `class_mfns` 按成员函数名单值收返回类型, 成对的
    /// `T* begin()` / `const T* begin() const` 挤在同一格时必须让非 const 版
    /// 胜出 —— 否则推导通道把 `bump(b.begin())` 的 `It` 推成 `const int*`,
    /// `*first = 1` 报 `assignment of read-only location` (ruler/style 首错)。
    /// sema 自己的 cv 决议另走 `refine_method_overload`, 不读这张表。
    #[test]
    fn d1106_non_const_member_wins_in_deduction_table() {
        let src = r#"
template <typename T> struct box {
  T *begin() { return 0; }
  const T *begin() const { return 0; }
};
template <typename It> void bump(It first) { *first = 1; }
int use_it(box<int> &b) { bump(b.begin()); return *b.begin(); }
"#;
        native_hir_of_src(src).expect("非 const 对象的 begin() 必须推出可写的 It");
    }

}
