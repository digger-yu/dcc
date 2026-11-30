//! C++ 模板完整单态化 (monomorphization)
//!
//! 职责:
//! 1. 收集模板声明 (模板类 / 模板函数 / 偏特化)
//! 2. 按类型实参实例化: 模板体内的类型形参替换为实参 (AST 级替换)
//! 3. 实例化缓存: 相同实参组合只实例化一次
//! 4. 模板函数隐式实参推导 (从调用实参类型推导 T)
//! 5. requires 约束求值 (概念过滤: 约束不满足则实例化失败 → SFINAE)
//!
//! 设计原则: 实例化 = 纯 AST 变换, 不依赖 lower 上下文;
//! 隐式推导需要调用点类型信息, 由 lower 计算好实参类型后调用.

use crate::cpp::cpp_const_eval::eval_nt_expr;
use crate::cpp::feature_degrade::SfinaeCtx;
use crate::cpp::mangle::{ArrayBound, CvBits, DeferredArrayBound, MangleType, NtOp, TplSegment};
use crate::cpp::parser::{
    ClassDecl, CppBody, CppDecl, CppExpr, CppStmt, DeclSpec, InitDeclarator, ParamDefault,
    SizeofArg, TemplateArgs, TemplateParam,
};

/// 按字节切分顶层模板实参列表 (逗号在 `<>` / `()` 内不算分隔符)
fn split_template_args(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for (i, b) in text.bytes().enumerate() {
        match b {
            b'<' | b'(' | b'[' => depth += 1,
            b'>' | b')' | b']' => depth -= 1,
            b',' if depth == 0 => {
                out.push(text[start..i].to_string());
                start = i + 1;
            },
            _ => {},
        }
    }
    let last = text[start..].to_string();
    if !last.trim().is_empty() || !out.is_empty() {
        out.push(last);
    }
    out
}

// ---------------------------------------------------------------------------
// D204: **限定名** (`nested-name-specifier`) 的深度 0 分段
// ---------------------------------------------------------------------------

/// 在**尖括号/括号深度 0** 上按 `::` 切分一条限定名 ([basic.lookup.qual]/1)。
///
/// 朴素的 `str::split("::")` 会砍穿实参表: 类外成员定义
/// `wi::int_traits<wi::hwi_with_prec>::get_precision` (真源 `gcc/wide-int.h:2079`)
/// 的所属类限定名 `wi::int_traits<wi::hwi_with_prec>` 会裂成
/// `["wi", "int_traits<wi", "hwi_with_prec>"]`, 于是**没有任何一段**是类符号,
/// sema 只能报 `unknown class` —— 而报错文本里的 `wi :: hwi_with_prec` 正是这条
/// 被切开的实参表。parser 交给 sema 的一直是**原始书写文本** (`parts.join("::")`),
/// 分段口径只有这一处真源。
///
/// 配平深度沿用 [`split_template_args`] / [`find_pattern_angle`] 的同一口径
/// (`<` `(` `[` 入栈, `>` `)` `]` 出栈, 下限截到 0 —— 词法上 `>>` 是单个 Shr token,
/// 但这里拿到的是**文本**, 逐字节计深天然把它算成两次闭合)。
/// 空段 (`::` 开头的全局限定标记 / 连续分隔) 一律滤掉, 与既有 `resolve_class_path`
/// 的 `filter(|p| !p.is_empty())` 行为一致。
pub fn split_qualified_depth0(path: &str) -> Vec<&str> {
    let bytes = path.as_bytes();
    let mut depth = 0i32;
    let mut out: Vec<&str> = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'<' | b'(' | b'[' => {
                depth += 1;
                i += 1;
            },
            b'>' | b')' | b']' => {
                depth = (depth - 1).max(0);
                i += 1;
            },
            b':' if depth == 0 && bytes.get(i + 1) == Some(&b':') => {
                let seg = path[start..i].trim();
                if !seg.is_empty() {
                    out.push(seg);
                }
                i += 2;
                start = i;
            },
            _ => i += 1,
        }
    }
    let last = path[start..].trim();
    if !last.is_empty() {
        out.push(last);
    }
    out
}

/// 一个限定名段 -> `(裸名, 书写的实参表文本)`。
///
/// 段是 `Tpl` 时第二段为 `None`; 是 `Tpl<a, b>` 时返回 `("Tpl", Some("a, b"))`
/// (剥掉外层 `<>`, 与 parser 侧 `PendingTemplateMember::written_args` 同一形态 ——
/// 那个字段是同一事实的另一种来源, 这里只是把拆解做成可复用的公开真源)。
/// 配平不完整 (`Tpl<A` / `Tpl<A> < B`) 时**整段按裸名返回** (`None`): 宁可让调用方
/// 沿用旧路径如实报「找不到这个类」, 也不猜一个身份 ([temp.spec] 的身份必须唯一)。
pub fn split_template_id_segment(seg: &str) -> (&str, Option<&str>) {
    let bytes = seg.as_bytes();
    let Some(lt) = find_lt_at_depth0(bytes) else {
        return (seg.trim(), None);
    };
    let mut depth = 0i32;
    let mut close = None;
    for (off, &b) in bytes.iter().enumerate().skip(lt) {
        match b {
            b'<' | b'(' | b'[' => depth += 1,
            b'>' | b')' | b']' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(off);
                    break;
                }
            },
            _ => {},
        }
    }
    let Some(gt) = close else {
        return (seg.trim(), None);
    };
    // `<...>` 之后除空白不能有别的 (`A<B> x` 不是一个类名段)。
    if !seg[gt + 1..].trim().is_empty() {
        return (seg.trim(), None);
    }
    (seg[..lt].trim(), Some(seg[lt + 1..gt].trim()))
}

/// 从 `open` 指向的 `<` 起找到配对的 `>` 下标 (字符串结束找不到返回 None)
fn find_angle_end(bytes: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0i32;
    for (i, &b) in bytes.iter().enumerate().skip(open) {
        match b {
            b'<' => depth += 1,
            b'>' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            },
            _ => {},
        }
    }
    None
}

/// nontype-fold 站的**诊断仪器** (`DCC_NTF_TRACE` 环境变量门控, 默认零行为影响):
/// 把「书写态实参表 / 折叠+补齐后的归一化实参表 / 偏特化模式表」三份口径在同一处
/// 打出来, 用来定位 [temp.arg.nontype] 默认实参没折成 `NonType` 的那一环。
/// 与 `DCC_TPL_DEBUG` (1371) / `DCC_SEMA_TRACE` 同一口径: 只在诊断时打开。
fn ntf_trace_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("DCC_NTF_TRACE").is_some())
}

/// [`PatternArg`] 的可读打印形态 (`DCC_NTF_TRACE` 专用, 不参与任何语义)。
fn ntf_pat_key(p: &PatternArg) -> String {
    match p {
        PatternArg::Formal(n) => format!("formal({n})"),
        PatternArg::Ptr(i) => format!("ptr({})", ntf_pat_key(i)),
        PatternArg::Ref(i) => format!("ref({})", ntf_pat_key(i)),
        // D311: 仅 DCC_NTF_TRACE 的打印形态, 但两格必须分开写, 否则日志里
        // `T&` 与 `T&&` 的模式看起来是同一个东西。
        PatternArg::RvalueRef(i) => format!("rref({})", ntf_pat_key(i)),
        // D576: 顶层 cv 单独一格, 日志里 `const T*` (ptr(cv(T))) 与 `T* const`
        // (cv(ptr(T))) 必须看得差别名。
        PatternArg::Cv { cv, to } => format!("cv{}({})", cv.sig_suffix(), ntf_pat_key(to)),
        PatternArg::Concrete(k) => format!("concrete({k})"),
        PatternArg::Const(v) => format!("const({v})"),
        PatternArg::Spec { primary, args } => format!(
            "spec<{primary}>([{}])",
            args.iter().map(ntf_pat_key).collect::<Vec<_>>().join(",")
        ),
        PatternArg::Pack(i) => format!("pack({})", ntf_pat_key(i)),
    }
}

/// Result of template matching with priority resolution
#[derive(Debug, Clone)]
pub enum BestMatchResult<'a> {
    FullSpec(&'a FullSpecEntry),
    /// 偏特化命中: (实例化后的声明, 形参名表, 实参表).
    /// `CppDecl` 远大于其它 variant 的负载, 故整体 `Box` 化以免
    /// `BestMatchResult` 被撑大 (变体尺寸差 > clippy 阈值).
    PartialSpec(Box<(CppDecl, Vec<String>, Vec<MangleType>)>),
    Primary(&'a TemplateDecl),
    NotFound,
}

/// 模板声明 (类模板或函数模板的统一包装)
#[derive(Debug, Clone)]
pub struct TemplateDecl {
    /// 模板名 (不含命名空间)
    pub name: String,
    /// 类型形参名列表 (T / U / ...)
    pub param_names: Vec<String>,
    /// 各形参默认实参
    pub defaults: Vec<Option<MangleType>>,
    /// requires 约束文本 (实例化时求值过滤)
    pub requires: Option<String>,
    /// 模板体 (Class 或 FreeFn)
    pub decl: CppDecl,
    /// 记录哪些形参是 pack
    pub is_variadic_param: Vec<bool>, // matches param_names
    /// 原始模板参数定义（用于识别模板模板参数）
    pub template_params: Vec<crate::cpp::parser::TemplateParam>,
    /// D111: 函数模板声明符**形参表**中各形参的默认实参**表达式** (长度与 FreeFn.params 一致,
    /// `Some`= 已成功解析的安全叶子默认 / `None`= 无默认或不可解析)。
    /// `deduce_args` 仅在「被省略的尾部形参都是 `Some`」时才允许少实参调用, 且
    /// native 调用点会据此补齐缺省实参 (保证值正确而非静默错值); 无默认/默认不可
    /// 解析的少给实参仍维持拒绝 (与 g++ 一致)。来自 `TemplateArgs::fn_param_defaults`。
    pub fn_param_defaults: Vec<ParamDefault>,
    /// D(anchor-cand) [temp.point]/1: **这一条候选**在顶层声明序列里的源码锚点
    /// (`usize::MAX` = 未登记, 调用方回落到 [`TemplateRegistry::anchor_of`])。
    ///
    /// 与 `anchors` 那张「同名首次出现」的表分开: 同一个函数模板常有两行 AST ——
    /// 命名空间内的**前置声明**与之后的**类外定义**, 两者锚点相距很远。实例体里
    /// 的非依赖名按**定义点**查找 ([basic.lookup.unqual]: 模板定义处的作用域), 所以
    /// 实例只能落在**选中那条候选**之后; 取首次出现 (声明) 的锚点会把实例排到
    /// 定义点之前, 而定义之前、声明之后又可能新开命名空间块 —— 体内引用那些块里
    /// 声明的名字 (如 `gcc/wide-int.h:2104` 的 `wi::eq_p_large`) 时 sema 单遍登记
    /// 还没见到它们, 报
    /// `'eq_p_large' not found in qualified name (完整路径 wi::, 限定符解析为类别名 '<not a class>')`。
    pub anchor: usize,
    /// 函数模板全特化的完整实参表; 主模板恒为 `None`。
    pub explicit_spec_args: Option<Vec<MangleType>>,
    /// 全特化用于推导的主模板形参类型; 普通候选恒为 `None`。
    pub deduction_params: Option<Vec<MangleType>>,
}

impl TemplateDecl {
    /// 模板去重指纹: 名称 + 形参名表 + requires + 函数签名.
    /// 只在同名模板冲突时计算, 用来区分"重复 include 的同一个模板"(指纹相同,
    /// 后者覆盖) 和"同名重载模板" (指纹不同, 两个候选都保留).
    pub fn fingerprint(&self) -> String {
        let mut s = String::new();
        s.push_str(&self.name);
        s.push('|');
        if let Some(args) = &self.explicit_spec_args {
            s.push_str("spec:");
            for arg in args {
                s.push_str(&type_key(arg));
                s.push(',');
            }
            s.push('|');
        }
        s.push_str(&self.param_names.join(","));
        s.push('|');
        s.push_str(self.requires.as_deref().unwrap_or(""));
        s.push('|');
        match &self.decl {
            // D(fix wi::neg): 类外/命名空间限定的**函数定义** (`template <typename T>
            // ..., wi::neg (const T &x) { … }`) 在 AST 里是 `MemberFn` 而不是 `FreeFn`
            // (限定链的收尾走同一条 class-out-of-line 解析), 而 `fingerprint` 原先
            // 只认 `FreeFn` ⇒ 两条 `wi::neg` 定义 (1 参 / 2 参) 都落进 `_ => "other"`,
            // 拿到**同一枚指纹**, `register_with_prefix` 的 retain 把先登记的那条
            // (1 参定义) 抹掉 ⇒ 只有声明的 1 参候选被推导选中, 链接期
            // `undefined reference to '__dcc_tplfn_wi_neg_86_long'`。
            // 与下面 `type_fingerprint` 的 FreeFn|MemberFn 同一支 ([temp.decls]/1.2:
            // 成员/限定函数的声明与定义是同一个实体, 重载按形参类型区分)。
            CppDecl::FreeFn { ret, params, .. } | CppDecl::MemberFn { ret, params, .. } => {
                s.push_str("fn(");
                for (n, t) in params {
                    s.push_str(n);
                    s.push(':');
                    s.push_str(&type_key(t));
                    s.push(',');
                }
                s.push_str("):");
                s.push_str(&type_key(ret));
            },
            CppDecl::Class(_) => s.push_str("class"),
            // D460: 构造模板的身份同样是「形参类型表」([over.load])。掉进
            // `_ => "other"` 时, 同一类的两条构造模板重载 —— `gcc/wide-int.h:781/784`
            // 的 `generic_wide_int (const T &)` 与 `generic_wide_int (const T &,
            // unsigned int)` —— 因为模板形参名同为 `T` 而拿到**同一枚指纹**, 于是
            // `register_with_prefix` 的 `retain` 把先登记的那条当成「同实体重声明」
            // 抹掉, 实例类的构造候选表永远只剩一枚 (实测 `ctorapply … cands=1`
            // 紧跟 `ctorwhy … why=deduce_none`, generator 21 枚 TU 的共同首错)。
            // 与上面 `OperatorFn` 那一格同族缺陷、同一修法。
            //
            // 这里按**类型**渲染而不写形参名: 类内声明 `GW (const T &)` 与类外定义
            // `GW (const T &x)` 依 [temp.decls]/1.2 是同一个实体, D413 就靠「同指纹
            // ⇒ 后到的覆盖前到的」把带体的那一份并进来; 名字一格若拆成两条候选,
            // 决议可能选中只有声明的那一份 (D413 第③片记过的同一件事)。
            CppDecl::Ctor { params, .. } => {
                s.push_str("ctor(");
                for (_, t) in params {
                    s.push_str(&type_key(t));
                    s.push(',');
                }
                s.push(')');
            },
            // D374: 运算符模板的身份同样是「名字 + 函数类型」。掉进 `_ => "other"`
            // 会让同一名字、同一形参名表的两条**重载**得到同一指纹, 于是
            // `register_with_prefix` 的 `retain` 把先声明的那条当成「同实体重声明」
            // 抹掉 —— 实测 `gcc/poly-int.h:1018` 与 `:1032` 的两条 `operator*`
            // (poly 在左 / poly 在右) 只剩后者, 前者的正确候选从未参与决议。
            CppDecl::OperatorFn {
                class: None,
                params,
                ret,
                ..
            } => {
                s.push_str("fn(");
                for (n, t) in params {
                    s.push_str(n);
                    s.push(':');
                    s.push_str(&type_key(t));
                    s.push(',');
                }
                s.push_str("):");
                s.push_str(&type_key(ret));
            },
            _ => s.push_str("other"),
        }
        s
    }

    /// D253: **类型身份**指纹 —— 名字 + 模板形参表 + requires + 逐位**参数类型** + 返回类型,
    /// 其中 `FreeFn` 与 `MemberFn` 同一支 ([over.load] 重载只看类型; [temp.decls]/1.2
    /// 成员函数模板的声明与定义是同一个实体)。
    /// 与 [`Self::fingerprint`] 的分工: 那个决定「表里是否再多一条候选」(不改, 改了会误并
    /// 别的候选, 实测过), 这个只在 `deduce_for_call` 里判「两条候选是否同一实体的两种书写」,
    /// 因此**绝不删表项**。非函数形态退化成 `fingerprint`, 保持「不同形态不互并」。
    pub fn type_fingerprint(&self) -> String {
        let mut s = String::new();
        s.push_str(&self.name);
        s.push('|');
        if let Some(args) = &self.explicit_spec_args {
            s.push_str("spec:");
            for arg in args {
                s.push_str(&type_key(arg));
                s.push(',');
            }
            s.push('|');
        }
        s.push_str(&self.param_names.join(","));
        s.push('|');
        s.push_str(self.requires.as_deref().unwrap_or(""));
        s.push('|');
        match &self.decl {
            CppDecl::FreeFn { ret, params, .. } | CppDecl::MemberFn { ret, params, .. } => {
                s.push_str("fn(");
                for (_, t) in params {
                    s.push_str(&type_key(t));
                    s.push(',');
                }
                s.push_str("):");
                s.push_str(&type_key(ret));
            },
            // D374: 运算符模板的身份是「名字 + 函数类型」, 与 FreeFn 同形
            // ([over.load]); 掉进 `_` 会让 `operator*` 的两条声明按退化指纹互并。
            CppDecl::OperatorFn {
                class: None,
                params,
                ret,
                ..
            } => {
                s.push_str("fn(");
                for (_, t) in params {
                    s.push_str(&type_key(t));
                    s.push(',');
                }
                s.push_str("):");
                s.push_str(&type_key(ret));
            },
            _ => s.push_str(&self.fingerprint()),
        }
        s
    }
}

/// D253: 这条模板声明的函数体是否**只是声明** (无体)。非函数形态按「有体」处理,
/// 使 `deduce_for_call` 的偏好不会把类模板候选卷进来。
fn decl_body_is_decl_only(decl: &CppDecl) -> bool {
    match decl {
        CppDecl::FreeFn { body, .. }
        | CppDecl::MemberFn { body, .. }
        | CppDecl::OperatorFn { body, .. } => body.is_decl,
        _ => false,
    }
}

fn fn_decl_param_types(decl: &CppDecl) -> Option<Vec<MangleType>> {
    match decl {
        CppDecl::FreeFn { params, .. }
        | CppDecl::MemberFn { params, .. }
        | CppDecl::Ctor { params, .. }
        | CppDecl::OperatorFn {
            class: None,
            params,
            ..
        } => Some(params.iter().map(|(_, ty)| ty.clone()).collect()),
        _ => None,
    }
}

fn free_fn_signature(
    decl: &CppDecl,
    params: &[String],
    args: &[MangleType],
) -> Option<(String, Vec<String>)> {
    let CppDecl::FreeFn {
        ret,
        params: fn_params,
        trailing_ret_type,
        ..
    } = decl
    else {
        return None;
    };
    let ret = trailing_ret_type.as_ref().unwrap_or(ret);
    Some((
        type_key(&substitute_type(ret, params, args)),
        fn_params
            .iter()
            .map(|(_, ty)| type_key(&substitute_type(ty, params, args)))
            .collect(),
    ))
}

/// D387: 函数形态的**声明级**默认实参表 (与模板层 `fn_param_defaults` 同一来源)。
fn decl_param_defaults(decl: &CppDecl) -> Option<&Vec<ParamDefault>> {
    match decl {
        CppDecl::FreeFn { param_defaults, .. } | CppDecl::MemberFn { param_defaults, .. } => {
            Some(param_defaults)
        },
        _ => None,
    }
}

fn decl_param_defaults_mut(decl: &mut CppDecl) -> Option<&mut Vec<ParamDefault>> {
    match decl {
        CppDecl::FreeFn { param_defaults, .. } | CppDecl::MemberFn { param_defaults, .. } => {
            Some(param_defaults)
        },
        _ => None,
    }
}

/// D387: 只补缺位。长度不齐 (= 两份表指的不是同一张形参表) 时整份跳过 —— 宁可不并。
fn merge_missing_defaults(dst: &mut [ParamDefault], src: &[ParamDefault]) {
    if dst.len() != src.len() {
        return;
    }
    for (d, s) in dst.iter_mut().zip(src) {
        if !d.has_default() && s.has_default() {
            *d = s.clone();
        }
    }
}

/// 偏特化条目：`template <typename T> class Foo<T*> { ... }`
#[derive(Debug, Clone)]
pub struct PartialSpecEntry {
    pub name: String,
    pub param_names: Vec<String>,
    /// 特化模式，逗号分隔的多形参文本 (增强)
    pub pattern_text: String,
    pub decl: CppDecl,
    /// D198: `pattern_text` 的**结构化**形态 (见 [`PatternArg`]).
    /// `Some` = 模式已完整解析, 匹配走结构化的 [`TemplateRegistry::match_pattern_arg`]
    /// (支持「模式实参本身是类模板特化」`int_traits<generic_wide_int<storage>>`,
    /// GCC `wide-int.h:1026`); `None` = 含当前解析器表达不了的语法, 退回
    /// `pattern_text` 的旧文本匹配, 行为与 D198 之前完全一致.
    pub patterns: Option<Vec<PatternArg>>,
    /// 模式文本的**声明作用域**命名空间链 (不含模板自己的名字, 如 `wi`)。
    ///
    /// [basic.lookup.unqual] 规定模式里的裸名 (`VAR_PRECISION`) 在该作用域里解释,
    /// 而实参侧的同名常量常由默认实参折叠成**限定名** (`wi::VAR_PRECISION`,
    /// 见 [`TemplateRegistry::member_const_written_name`])。两侧逐字比键因此永远
    /// 不等 —— `binary_traits<T1,T2,VAR_PRECISION,FLEXIBLE_PRECISION>` 偏特化
    /// 在 GCC `wide-int.h:482` 的现场会静默不选, 类型链 `::result_type` 随之
    /// 解析失败。匹配时用它给裸名补出限定形态。
    pub scope_prefix: String,
}

/// D198: 偏特化**单个模式实参**的结构化形态.
///
/// 旧实现只有 `pattern_text` 字符串, 匹配靠 `pat.replace('*',"") == type_key(arg)`,
/// 于是表达不了 [temp.class.spec]/4-5 里最重要的一类模式: 实参位上是
/// **另一个类模板的特化** (`int_traits<generic_wide_int<storage> >`). 单态化后
/// 传入的实参是已实例化的类 (`Class("__dcc_template_gw_storage")`), 与模式文本
/// 没有任何可比性的字面形态 —— 只能靠**结构**匹配: 把模式读成
/// `Spec{primary: "generic_wide_int", args: [Formal("storage")]}`, 再把实参
/// **反 destructuring** 成 (主模板, 具体实参表) 后逐位递归比对.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatternArg {
    /// 形参占位 (`T`): 匹配任意实参并绑定 (同形参二次出现要求绑定一致, M29)
    Formal(String),
    /// 指针模式 (`T*` / `int**`): 剥一层指针后继续匹配
    Ptr(Box<PatternArg>),
    /// 引用模式 (`T&`)
    Ref(Box<PatternArg>),
    /// D311: 右值引用模式 (`T&&`)。与 [`Self::Ref`] **分开**两格: 折成一格就意味着
    /// `vector<T&>` 与 `vector<T&&>` 两条偏特化在结构匹配里是同一个模式 —— 与链接名
    /// 那条同一层的缺陷 (`T&`/`T&&` 塌成同一个实例化键)。
    RvalueRef(Box<PatternArg>),
    /// D576 [temp.class.spec] + D317: 模式这一段自带**顶层 cv** (`Q<const T>` /
    /// `Q<T* const>` / `Q<T const>`)。与 `Ptr`/`Ref` 分格, 因为这一位在类型层就有
    /// 自己的一层 ([`MangleType::Qualified`]): `const T*` 的 const 属于**所指**,
    /// `T* const` 的 const 属于指针自身 —— 并成一格就让这两条偏特化塌成同一个模式
    /// (实测 g++ 对 `Q<const int*>` 给 `T*` 那一支、对 `Q<int* const>` 给 `const T`)。
    Cv { cv: CvBits, to: Box<PatternArg> },
    /// 具体类型模式: 存的是 [`type_key`] 形态的键 (`int` / `void` / `Foo` / `n5`)
    Concrete(String),
    /// 非类型字面量模式 (`true` / `false` / `4`)
    Const(i64),
    /// **特化模式**: 主模板 `primary` 带 `args` 个模式实参
    Spec {
        primary: String,
        args: Vec<PatternArg>,
    },
    /// D334: 末段的**形参包展开** (`Nrest...` / `Ts...`)。`...` 不是类型语法,
    /// 交给 `MangleType::parse` 只会退化成一枚 identifier, 于是偏特化退回旧文本
    /// 通道、静默不选, 类内 `static constexpr` 初值折不出值 (GCC configure 的
    /// `11__test_variadic_templates` 六条 `static_assert` 全成空转警告)。
    /// 匹配时由 `pick_partial` 把**剩余实参整段**绑成 `VariadicPack`。
    Pack(Box<PatternArg>),
}

/// 顶层逗号切分 (`a< b, c >, d` -> [`a< b, c >`, `d`]), 复用实参切分口径.
fn split_pattern_args(text: &str) -> Vec<String> {
    split_template_args(text)
}

/// 找出 `s` 里第一个与开头标识符配对的 `<`…`>` 区间 (返回 `<` 与 `>` 的下标).
fn find_pattern_angle(s: &str) -> Option<(usize, usize)> {
    let bytes = s.as_bytes();
    let lt = find_lt_at_depth0(bytes)?;
    let mut depth = 0i32;
    for (i, &b) in bytes.iter().enumerate().skip(lt) {
        match b {
            b'<' => depth += 1,
            b'>' => {
                depth -= 1;
                if depth == 0 {
                    return Some((lt, i));
                }
            },
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            _ => {},
        }
    }
    None
}

/// 第一个不在括号内的 `<` 下标.
fn find_lt_at_depth0(bytes: &[u8]) -> Option<usize> {
    let mut paren = 0i32;
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'(' | b'[' => paren += 1,
            b')' | b']' => paren -= 1,
            b'<' if paren == 0 => return Some(i),
            _ => {},
        }
    }
    None
}

/// 是否是合法的 (可含 `::` 限定的) 类型/模板名字片段.
fn is_pattern_ident_chars(s: &str) -> bool {
    let mut bytes = s.as_bytes().iter();
    match bytes.next() {
        Some(&b'_') | Some(b'a'..=b'z') | Some(b'A'..=b'Z') => s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b':'),
        _ => false,
    }
}

/// D198: 多词内置类型模式文本 → [`type_key`] 的键 (`"unsigned int"` → `"uint"`).
///
/// 旧文本匹配把 pattern 原文 (`unsigned int`) 与实参键 (`uint`) 直接比对, 于是
/// 这类**内置类型精确模式**从来匹配不上 —— 本表只**新增**能识别的键, 认不出的
/// 文本一律 `None` (整条 pattern 退回旧文本匹配), 不会让任何原有匹配变严.
fn builtin_pattern_key(s: &str) -> Option<&'static str> {
    let k = match s {
        "void" => "void",
        "bool" => "bool",
        "char" => "char",
        "signed char" | "short char" => "schar",
        "unsigned char" => "uchar",
        "short" | "short int" | "signed short" | "signed short int" | "short int" => "short",
        "unsigned short" | "unsigned short int" => "ushort",
        "int" | "signed" | "signed int" => "int",
        "unsigned" | "unsigned int" => "uint",
        "long" | "long int" | "signed long" | "signed long int" => "long",
        "unsigned long" | "unsigned long int" => "ulong",
        "long long" | "long long int" | "signed long long" | "signed long long int" => "llong",
        "unsigned long long" | "unsigned long long int" => "ullong",
        "float" => "float",
        "double" => "double",
        "long double" => "ldouble",
        "wchar_t" => "wchar",
        _ => return None,
    };
    Some(k)
}

/// D198: 解析偏特化的**单个**模式实参. `None` = 表达不了 (数组、成员 `::type`、
/// 模板模板实参、带限定 `A::B<…>` 之类), 调用方据此把整条 pattern 退回旧文本匹配.
fn parse_pattern_arg(raw: &str, param_names: &[String]) -> Option<PatternArg> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    // D334 [temp.variadic]: 形参包展开段 (`Nrest...` / `Ts ...`) 必须先于指针/引用
    // 后缀判 —— 这一格不是类型语法, 交给 `MangleType::parse` 会退化成 identifier,
    // 整条偏特化随即退回旧文本通道。剥掉 `...` 后按普通模式段递归解析。
    if let Some(rest) = s.strip_suffix("...") {
        let rest = rest.trim();
        if rest.is_empty() {
            return None;
        }
        return Some(PatternArg::Pack(Box::new(parse_pattern_arg(rest, param_names)?)));
    }
    // 指针 / 引用后缀: `T*`、`int *`、`T&`、`T&&`
    if let Some(rest) = s.strip_suffix('*') {
        return Some(PatternArg::Ptr(Box::new(parse_pattern_arg(rest, param_names)?)));
    }
    // D311: `&&` 必须先于 `&` 判 —— 反过来时 `T&&` 会被剥成 `T&` 再套两层 `Ref`,
    // 而 `Ref(Ref(_))` 匹配不上任何真实类型 ([dcl.ref]/9 之后根本没有「引用的引用」)。
    if let Some(rest) = s.strip_suffix("&&") {
        return Some(PatternArg::RvalueRef(Box::new(parse_pattern_arg(rest, param_names)?)));
    }
    if let Some(rest) = s.strip_suffix('&') {
        return Some(PatternArg::Ref(Box::new(parse_pattern_arg(rest, param_names)?)));
    }
    // D576 [dcl.type.cv]: 走到这里说明**这一层**没有指针/引用后缀, 于是剩下的
    // `const` / `volatile` (前置 `const T` 或后置 `T const`) 就是这一层的顶层 cv。
    // 顺序是判据本身: `const T*` 的那一位属于**所指**, 必须等上面剥掉 `*` 之后由
    // 递归层去吃 —— 在这里剥会把 `const T*` 编成 `T* const`, 两条偏特化互换。
    let (cv, rest) = split_pattern_top_cv(s);
    if !cv.is_none() {
        return Some(PatternArg::Cv {
            cv,
            to: Box::new(parse_pattern_arg(&rest, param_names)?),
        });
    }
    if let Some((lt, gt)) = find_pattern_angle(s) {
        let head = s[..lt].trim();
        // 头部必须是纯名字; 尾部除空白不能有别的 (`vector<int>&` 已在上面剥掉)
        if !is_pattern_ident_chars(head) {
            return None;
        }
        if !s[gt + 1..].trim().is_empty() {
            return None;
        }
        // 形参名后面跟 `<…>` 是**模板模板实参**模式, 本匹配器不支持 -> 退回旧路径.
        if is_param_name(head, param_names) || is_param_name(short_name(head), param_names) {
            return None;
        }
        let inner = &s[lt + 1..gt];
        let args = split_pattern_args(inner)
            .iter()
            .map(|a| parse_pattern_arg(a, param_names))
            .collect::<Option<Vec<_>>>()?;
        return Some(PatternArg::Spec {
            primary: head.to_string(),
            args,
        });
    }
    // 无尖括号: 形参 / 非类型字面量 / 具体类型名
    if is_param_name(s, param_names) {
        return Some(PatternArg::Formal(s.to_string()));
    }
    if let Some(v) = TemplateRegistry::parse_non_type_pattern(s) {
        // 只有真是非类型模式才当字面量: `true`/`false`/数字不可能是类型名.
        if matches!(s, "true" | "false")
            || s.chars().next().is_some_and(|c| c.is_ascii_digit())
            || s.starts_with('-')
            || s.starts_with('n')
        {
            return Some(PatternArg::Const(v));
        }
    }
    // 单词类型名 (`int` / `Foo` / `ns::Bar`) 或多词内置类型 (`unsigned long long`):
    // 键与 `type_key` 同源 (`::` 摊平), 认不出来的文本退回旧匹配.
    let collapsed = collapse_spaces(s);
    if let Some(k) = builtin_pattern_key(&collapsed) {
        return Some(PatternArg::Concrete(k.to_string()));
    }
    if is_pattern_ident_chars(s) {
        return Some(PatternArg::Concrete(s.replace("::", "_")));
    }
    None
}

/// D576: 取出一段模式文本**这一层**的顶层 cv 与剥掉它之后的剩余文本
/// ([dcl.type.cv]: `const T` / `T const` / `const volatile T`)。两种拼法都收, 重复的
/// 关键字合并进同一格 —— 与 [`MangleType::qualified`] 的幂等归一同口径。
/// 剩余文本交回既有递归 (`T * const` 要剥完 const 才看得见那一层 `*`)。
fn split_pattern_top_cv(s: &str) -> (CvBits, String) {
    let mut cv = CvBits::default();
    let mut cur = s.trim().to_string();
    loop {
        let (bit, rest) = if let Some(r) = cur.strip_prefix("const ") {
            (CvBits::CONST, r)
        } else if let Some(r) = cur.strip_prefix("volatile ") {
            (CvBits::VOLATILE, r)
        } else if let Some(r) = cur.strip_suffix(" const") {
            (CvBits::CONST, r)
        } else if let Some(r) = cur.strip_suffix(" volatile") {
            (CvBits::VOLATILE, r)
        } else {
            break;
        };
        cv = cv.union_with(bit);
        cur = rest.trim().to_string();
    }
    (cv, cur)
}

/// 把连续空白压成单个空格 (pattern 文本是 token 拼写, `long  long` 之类很常见).
fn collapse_spaces(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// D204: 把**书写文本**形态的实参归一到 [`parse_pattern_arg`] 能吃的形状。
///
/// 必要而不是修饰: parser 摘取限定名里的实参表走的是**token 拼接**
/// (`CppParser::scan_template_args_text_after_lt`), 于是源码里写 `wi::hwi_with_prec`
/// 的地方到 sema 手上是 `wi :: hwi_with_prec`。C++ 标识符里不可能有空白, 所以
/// **贴着 `:` 的空白**可以整段删掉; 其余空白折成单个空格 (`unsigned   int` →
/// `unsigned int`, 与 [`collapse_spaces`] 同一口径)。指针/引用形 `int *` 由
/// `parse_pattern_arg` 自己的 `strip_suffix('*')` + `trim` 处理, 这里不动。
pub fn normalize_written_arg_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_colon = false;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if !c.is_whitespace() {
            prev_colon = c == ':';
            out.push(c);
            continue;
        }
        // 空白段: 左边贴着 `:` 或右边第一个非空白字符是 `:` -> 整段丢弃
        let next_nonspace = chars.clone().find(|ch| !ch.is_whitespace());
        while let Some(&n) = chars.peek() {
            if !n.is_whitespace() {
                break;
            }
            chars.next();
        }
        if prev_colon || next_nonspace == Some(':') {
            continue;
        }
        if !out.is_empty() && !out.ends_with(' ') {
            out.push(' ');
            prev_colon = false;
        }
    }
    out.trim().to_string()
}

/// 全特化条目：`template<> class Foo<void> { ... }`
#[derive(Debug, Clone)]
pub struct FullSpecEntry {
    /// 被特化的主模板名
    pub name: String,
    /// 指定的类型实参 [void] 或 [int, double] 等
    pub specific_args: Vec<MangleType>,
    /// 特化体的**完整**类声明: 基类列表 + 全部成员 + 成员访问级别.
    /// 早前只存 `CppBody`, 展开时仅取回 MemberVar/Typedef —— 基类与
    /// `enum { value = N }` / 成员函数这类静默丢失会直接算错 trait 取值.
    pub class: crate::cpp::parser::ClassDecl,
}

/// 普通 (非模板) 类里参与**编译期常量折叠**的信息.
///
/// [temp.arg.nontype] 规定非类型实参是一个常量表达式, 而 traits 惯用法把
/// 这个常量写在类体里 (`enum { value = N }` / `static const bool value = ...`),
/// 并且绝大多数实例的 `value` 是**继承**来的
/// (`struct is_pointer<T*> : true_type {}`). 模板实参折叠必须沿这条继承链取值;
/// 普通类不是模板实例, 不在 `inst_cache` 里, 因此单独建一张表.
#[derive(Debug, Clone, Default)]
pub struct PlainClassLayout {
    fields: Vec<(MangleType, crate::cpp::parser::Access)>,
    has_virtual_fn: bool,
    has_virtual_base: bool,
    is_union: bool,
}

#[derive(Debug, Clone, Default)]
struct RegistryLayoutFacts {
    is_standard_layout: bool,
    has_fields: bool,
    base_ids: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct PlainClassInfo {
    /// 类体内可折成整数的常量 (成员名 -> 值)
    consts: Vec<(String, i64)>,
    /// 基类 (类名 -> 模板实参; 非模板基类实参为空)
    bases: Vec<(String, Vec<MangleType>)>,
    /// 类体引入的**成员名** (typedef / 嵌套类 / enum 及其枚举量 / 变量 / 函数)。
    /// [temp.deduct]/8 的“依赖名是否存在”判据只看名字, 不需要代入后的类型。
    member_names: Vec<String>,
    /// [class.conv.fct]/1: 类体声明的**用户定义转换函数**的转换目标类型
    /// (`operator machine_mode () const` ⇒ `Class("machine_mode")`)。
    ///
    /// 唯一读者是 [`TemplateRegistry::params_accept_call_args`] 的可行性闸:
    /// D279 的「类族名不同 ⇒ 不可行」判据只有在这一问**确实没有转换函数**时才成立
    /// ([over.best.ics]/1 允许用户定义转换序列), 见 `class_arg_converts_to`。
    conv_targets: Vec<MangleType>,
    /// `None` 表示类体含有本站无法完整建模的布局事实, 谓词不得据此猜真值。
    layout: Option<PlainClassLayout>,
}

/// D480/D495: 一枚**具体**形参 (不含候选自身的模板形参) 接一枚实参所要走的路。
///
/// 三档由 [over.ics.rank]/3.2 排序，而不是由「可行/不可行」二值决定：把 `User` 并进
/// `None` 就是把 g++ 合法的形换成硬错 (`D497` 那一格)，把 `User` 并进 `Identity` 就是
/// 语料 `poly_int` 那一族的 catch-all 抢走具体 tag (`D480` 那一格，委托链没有基例)。
/// 声明顺序即优先级，消费点只有 [`TemplateRegistry::ctor_concrete_serves`] 一处。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ConcreteServe {
    /// 不需要任何转换: 形参与实参是
    /// 同一个类型，或形参那枚是实参那枚的传递基类 (派生→基类是标准转换)。
    Identity,
    /// 需要一次用户定义转换 (转换构造函数 / 转型函数) —— 可行，但排在 `Identity` 之后。
    User,
    /// 没有任何转换路径 (两枚互不相干的类)。
    None,
}

/// 模板注册表 + 实例化缓存
#[derive(Debug, Clone, Default)]
pub struct TemplateRegistry {
    pub templates: Vec<TemplateDecl>,
    // 所有下标只随模板登记入口移动，顺序与 templates 一致。
    template_name_indices: std::collections::HashMap<String, Vec<usize>>,
    template_short_name_indices: std::collections::HashMap<String, Vec<usize>>,
    template_fingerprint_indices: std::collections::HashMap<String, usize>,
    pub partials: Vec<PartialSpecEntry>,
    /// 全特化注册表
    pub full_specs: Vec<FullSpecEntry>,
    /// 实例化缓存：key = `name<arg0,arg1,...>` 编码 → 实例化结果
    pub inst_cache: std::collections::HashMap<String, CppDecl>,
    /// 实例化顺序记录 (key 列表，供 lower 按依赖序输出)
    pub inst_order: Vec<String>,
    /// 概念定义注册表 (concept name -> body_text)
    pub concepts: std::collections::HashMap<String, String>,
    /// 概念的形参名表 (concept name -> [T, U, ...]), 用于把概念体中的
    /// 形参正确绑定到使用点实参 (概念形参名与外层模板形参名不必一致)
    pub concept_params: std::collections::HashMap<String, Vec<String>>,
    /// 模板/概念定义在顶层声明序列中的锚点 (前缀存活声明数),
    /// 实例化结果按此锚点插回定义点之后, 保持 C++ 的"定义先于使用"顺序
    pub anchors: std::collections::HashMap<String, usize>,
    /// 参数包摊平失败的首个原因.
    ///
    /// 必须向调用方报硬错: 不能把"摊平失败"退化成 `None` —— 那会被上游误判为
    /// "候选集为空 (SFINAE)", 把实现缺陷伪装成合法的重载决议失败.
    pub pack_expand_error: Option<String>,
    /// 普通类的编译期常量与基类链 (键为**源码书写形态**的类名, 同时登记剥掉
    /// 命名空间前缀的末段名). 见 [`PlainClassInfo`].
    pub plain_classes: std::collections::HashMap<String, PlainClassInfo>,
    /// 枚名 → 本 TU 内出现过的完整枚名链; 裸名只在唯一时参与类型身份判定。
    pub enum_types: std::collections::HashMap<String, Vec<String>>,
    /// D595: **一个作用域直接引入的编译期常量** —— 键是书写形态的作用域名 (`""` = 全局
    /// 命名空间作用域), 值是那一级 `名字 → 值` (枚举体的枚举量 + 可折的 `static const`
    /// / `constexpr` 变量), 由 [`Self::index_scope_consts`] 在建表时填。
    ///
    /// 为什么必须有这一张: [basic.lookup.unqual]/1 规定**非限定名**的查找沿词法外层一路
    /// 向上 —— 嵌套类成员的初值 `static const E v = A;` 里的 `A` 属于**包围作用域**
    /// (类或命名空间) 引入的枚举量, 而不是本类成员。修前求值环境只有本类体内那几枚
    /// (`class_decl_const_by_init` 的 `env` 只收自己的 `Enum` 与先声明的静态成员),
    /// 于是 `A` 恒为「求不出」⇒ 整条 `X<…>::v` 折不出常量 ⇒ 拿它作非类型实参的那一族
    /// traits 偏特化永不匹配 (实测榜首 13 枚 generator TU 停在
    /// `poly_coeff_traits<C, int_traits<C>::precision_type>::init_cast<…>::type`)。
    /// 这张表同时是「限定名 `Scope::name` 究竟是不是一个常量」的**唯一**答案来源
    /// ([`Self::scope_const`]) —— 命名空间作用域的枚举量过去没有任何一处表收着, 折叠
    /// 只能退化成「按书写名比」, 于是 `wi::VAR` 与 `int_traits<T>::precision_type`
    /// 靠名字碰巧相等才算匹配上 (实测命名空间那一形绿是**运气**, 类那一形就红)。
    pub scope_consts: std::collections::HashMap<String, Vec<(String, i64)>>,
    /// D595: 类名 (完整限定名与末段短名两个键, 规则同 [`Self::plain_classes`]) → 它的
    /// **词法外层作用域链** (由内到外, 末尾恒为全局 `""`)。建表处只有一处
    /// ([`Self::index_plain_class_rec`], 它天然知道 `prefix`), 唯一读者是
    /// [`Self::const_scope_chain`]。
    ///
    /// 为什么不现场从短名推: 短名在不同命名空间/包围类里重名是常态 ([basic.lookup.classref]),
    /// 「扫一遍表找以 `::短名` 结尾的那个键」会把别人的外层作用域安到它头上 (静默错值)。
    pub class_outer_scopes: std::collections::HashMap<String, Vec<String>>,
    /// D619: 类名的**末段短名** → 本 TU 里以这个短名出现过的**完整书写链**集合
    /// (`O::I`、`n::O::I`、顶层就是短名自己)。建表处只有一处
    /// ([`Self::index_plain_class_rec`], 它同时拿着 `prefix` 与 `c.name`)，唯一读者是
    /// [`Self::unique_class_chain`]。
    ///
    /// 为什么必须有这一张: 声明 `O::I i;` 时 parser 把变量的类型记成末段 `Class("I")`
    /// (parser.rs 的 `parts.last()` 口径)，而类体内的成员模板按**书写链**登记成
    /// `O::I::f` ([`Self::register_with_prefix`]) —— 使用点手里只有 `I`，问 `I::f` 永远
    /// 落空 ⇒ 假拒 (`member 'f' not found` 硬错)。
    ///
    /// 判据与 [`Self::type_name_prefixes`] 同一条 (D204/D268): **唯一才归一，歧义一律不答**。
    /// 为什么不复用那张表: [`Self::note_type_name_prefix`] 刻意跳过嵌套类
    /// (`is_nested`) —— 把裸名 `Inner` 归一成 `Outer::Inner` 会把另一个包围类的同名嵌套类
    /// 顶掉 ([basic.lookup.classref])，那是静默错值；本表不做归一，只回答「这个短名在
    /// 本 TU 里是否只有**一个**可能的链」，答不出就交回原样 (假拒，不新增静默)。
    pub class_scope_chains: std::collections::HashMap<String, Vec<String>>,
    /// D204: 命名空间作用域**类型名** (类 / typedef / using) 的「末段裸名 → 见过的
    /// 前缀集合」表, 口径与 [`FwdClassTemplate::prefixes`] 一致 (`""` = 全局)。
    ///
    /// 它唯一回答的问题是: 一个**裸名**类型实参 (`X`) 在本 TU 里是否只可能是
    /// 某一个类 (`ns::X`)。唯一才归一, 歧义一律不动 —— 见
    /// [`Self::canonical_type_arg_name`]。
    pub type_name_prefixes: std::collections::HashMap<String, Vec<String>>,
    /// D610: **枚名 → 它的声明作用域集合** (`""` = 全局)。与 [`Self::type_name_prefixes`]
    /// 同一口径、同一「唯一才归一, 歧义一律不动」的规则, 但**另立一张表**: 那张表会把
    /// 裸类型名归一成限定名, 而枚名挂在类下时「另一个类里同名的枚」是合法 C++
    /// (`struct P { enum E { v }; }; struct Q { enum E { v }; };`), 归一就是静默错值。
    ///
    /// 它唯一回答的问题是: 书写成 `E14::z` 的这枚**裸限定符**在本 TU 里是否只有
    /// 一个可能的声明作用域。是 ⇒ 可以按那一级去问 [`Self::scope_const`];
    /// 否 (全局一枚 + 类里一枚, 或两类各一枚) ⇒ 一律不答 —— 这也顺手补掉一处
    /// 本站自己开出来的错值口子: 只按书写名去命中全局那一格, 会把「在 `A` 里写
    /// `E14::z` 其实指 `A::E14::z`」这件事读成全局那枚的值 ([basic.lookup.qual]/4)。
    pub const_scope_prefixes: std::collections::HashMap<String, Vec<String>>,
    /// D204: 本 TU 内出现过的**模板形参名**全集 (主模板 / 偏特化 / 前置声明的形参)。
    ///
    /// 形参名是**依赖名** ([temp.dep.type]): 它代表哪个类要等代入实参才知道, 绝不能
    /// 在实参折叠里被钉成某个同名的命名空间类 (那是静默错值, 比硬错更坏)。
    pub formal_param_names: std::collections::HashSet<String>,
    /// **typedef / using 别名** → 目标类型 (键名规则与 [`Self::plain_classes`] 相同)。
    ///
    /// traits 惯用法几乎都靠别名缩短书写:
    /// ```cpp
    /// typedef integral_constant<bool, true> true_type;
    /// template <typename T> struct is_pointer : false_type {};
    /// ```
    /// `true_type` 不是类名而是别名, 因此 `true_type::value` 与基类子句里的
    /// `: false_type` 都不在 `plain_classes` 里 —— 必须有一张别名表把名字还原成
    /// 目标类型后再走同一条常量/成员查找, 否则继承链在这里断掉。
    pub type_aliases: std::collections::HashMap<String, MangleType>,
    /// **类体内的成员 typedef**: 限定名 `Owner::member` → 目标类型。
    ///
    /// D235 [difflib]/1 + [temp.arg.type]: typedef 名与它的目标**是同一个类型**,
    /// 所以「限定名作为一个模板实参出现」时必须按目标类型参与身份判定。这条与
    /// [`Self::type_aliases`] 分开记账, 因为后者的键是命名空间作用域的别名, 其
    /// 短名回退口径 (`get(short_name)`) 不适用于「不同包围类里的同名成员」。
    ///
    /// 真身是 `gcc/vec.h:448` 的
    /// ```cpp
    /// template<typename T, typename A = va_heap,
    ///          typename L = typename A::default_layout> class vec;
    /// ```
    /// `A` 绑到 `va_heap` 后默认实参成了 `va_heap::default_layout`, 而
    /// `struct va_heap { typedef vl_ptr default_layout; }` (`:286`) 说明它就是
    /// `vl_ptr`。不查这张表, 使用点 `vec<char*>` 的实参表停在**别名本身**, 于是
    ///   * 实例键算成 `__dcc_template_vec_p_char_va_heap_va_heap_default_layout`
    ///     (一个从未被定义的实体) → `base class '…' is incomplete`
    ///     (实测 generator 16/26 TU 的首错),
    ///   * 偏特化 `vec<T, va_heap, vl_ptr>` (`:41209` 那一支) 因第三段
    ///     concrete 名不等而**永不匹配** → 成员退到主模板 (`member not found`)。
    pub member_typedefs: std::collections::HashMap<String, MangleType>,
    /// D101: **前置声明但尚无定义的类模板**的元信息, 以末段裸名为键.    ///
    /// `template<typename> class opt_mode;` 这类声明的体是 `Typedef{Class(name),name}`
    /// 自指占位: 既无类体可实例化, 也绝不能登记成别名模板 (否则 `opt_mode<int>`
    /// 会被塌成裸基名). 但使用点 `opt_mode<scalar_mode>` 是**合法的** (typedef
    /// 到不完整类型、取其指针/引用都允许), 且不同实参必须是不同类型. 记下这些
    /// 元信息, 让 sema `convert_type` 只在**实参个数合法**且**该裸名在本 TU 内唯一
    /// 对应一个类模板**时, 才按 `instantiated_class_name` 把该特化登记成不完整类
    /// (保留 specialization 身份); 元数非法或跨命名空间歧义一律维持干净硬错 ——
    /// 杜绝「元数写错被静默接受」与「跨命名空间同裸名塌成同一类型」两类静默错值.
    pub fwd_class_templates: std::collections::HashMap<String, FwdClassTemplate>,
    /// D198: **实例名 → (主模板名, 该实例的具体实参表)** 的身份表.
    ///
    /// 偏特化的模式实参可以是另一个类模板的特化 (`int_traits<generic_wide_int<storage> >`,
    /// GCC `wide-int.h:1026`), 而单态化后传进来的实参**已经是实例化后的类名**
    /// (`Class("__dcc_template_gw_storage")`) —— 光看这个名字无法可靠地反推出
    /// (主模板, 实参表). 唯一可靠的真源是**生成这个名字的那一次实例化**: 在
    /// [`Self::instantiate_class`] 三条分支 (全特化 / 偏特化 / 主模板) 都用
    /// `instantiated_class_name(主模板, 实参)` 落地实例名, 于是同一处顺手记下
    /// 身份, 让模式匹配能把实例名**再 destructuring 回** (主模板, 实参).
    ///
    /// 身份单源性: 键就是 `instantiated_class_name` 的产物, 值就是当次算 `key_for`
    /// 用的实参表, 与 `type_key`/`key_for`/`instance_class_name` 同一份口径;
    /// 表只增不改 (`entry().or_insert_with`), 因此不同特化也不可能互相覆盖.
    pub instance_identity: std::collections::HashMap<String, (String, Vec<MangleType>)>,
    /// D440: 实例类名 → 生成它的那个类模板**实际形参名**集合。
    ///
    /// 偏特化存**被选中那枚特化**的形参名, 主模板存主模板的; 全特化没有形参 (空集)。
    /// 实例类体已经按实参代入, 这些名字不再是类型 —— 它们只作「代入缺口」的依赖判定
    /// 上界。过去调用点用**本 TU 全体**模板形参名判依赖, 于是一枚与任何形参同名的
    /// **具体类** (GCC `hash_set<K*>` 的全局 `struct K` 与 libstdc++ 里
    /// `template<typename K, typename V>` 的形参 `K`) 在实例体里被判成依赖,
    /// `std::move (value_type &x)` 永不单态化。作用域实测: 体被走查时形参早已代入,
    /// 唯一可能残留的形参名只能来自生成它的那枚模板 —— 就是本表。
    pub instance_dep_params: std::collections::HashMap<String, std::collections::HashSet<String>>,
    /// D451: 摊平后的**嵌套实例名** → 产出它的那枚实例类名。
    ///
    /// `hash_map<…>::hash_entry` 一旦按 D301 的 [`nested_instance_name`] 铸成
    /// `__dcc_template_hash_map_…_hash_entry`, 「它由谁产出」这个事实就从类型文本上
    /// **消失**了: 引用收集端只看见一枚 `Class(裸名)` 叶子, 于是消费者
    /// (`hash_table<那枚叶>`) 与它的包围类之间不挂依赖边 —— D244 的落位上界也不沿一条
    /// 不存在的边下传, 结果消费者被拉到包围类**之前** (`gcc/genattr.cc` 实测
    /// `emit#143 hash_table… anchor=3890 cap=3890` 而 `emit#274 hash_map… top=4829`),
    /// 那一格到站时只剩前向占位 ⇒ `__has_trivial_destructor (hash_entry)` 判 incomplete
    /// (generator 18/23 TU 榜首, 台账 `D451`)。
    ///
    /// 账必须记在铸名那一处 —— 只有它同时看得见 (包围实例, 嵌套成员), 别处按文本反推
    /// 就得在「哪一段前缀才算一枚完整实例名」上再造一份命名规则 (两份真源必漂移)。
    /// 值只记包围实例名, 它的 (主模板, 实参) 由 [`Self::instance_identity`] 查, 不在这里
    /// 复制第二份。
    pub nested_entity_owner: std::collections::HashMap<String, String>,
    /// D(is-a) [temp.expl.spec]/1: **成员函数模板的显式特化** ——
    /// `template <> template <> bool H<具体实参>::test (具体形参表) { … }`。
    ///
    /// parser 把这种双重空模板头剥成类外的**裸** `MemberFn { class: "H<…>" }`
    /// (D281: 由 sema 并回那个实例类的作用域)。native 重写器在处理
    /// `H<…>::test (x)` 时若只看类内那条**泛型**成员模板, 会把它实例化出来并
    /// 改写成实例调用, 显式特化就被**静默绕过** —— 实测 `H<const insn *>::test`
    /// 的显式特化返回 true 而 dcc 读到 false (g++ 0 / dcc 1); print-rtl 里更直接:
    /// 泛型体的 `H<T *>::test (p)` 绑不上 const 实参 (`invalid conversion`)。
    /// 命中本表的调用点因此**不属于单态化通道**, 原样交 sema 的类作用域决议。
    /// 键: (主模板规范名, `key_for(归一化实参表)`, 成员名); 值: 各枚特化的形参类型表。
    pub member_template_expl_specs:
        std::collections::HashMap<(String, String, String), Vec<Vec<MangleType>>>,
    /// D(wide-int): 已按需登记过的 `(实例类名, 成员运算符码)` 对 —— 见
    /// [`Self::register_instance_operator_template`]。复合赋值的成员运算符模板只在
    /// 真正出现 `a op= b` 时登记, 这张表让同一用点在实例体多次走查时不重扫类体。
    pub registered_instance_ops: std::collections::HashSet<(String, String)>,
    /// D(cc1-lambda-arg) 第 18 轮（续 33）: `auto x = [..]{…};` 的**闭包签名**,
    /// 键是 parser 铸的闭包名 (`__lambda_N`)。
    ///
    /// 为什么需要跨 native / sema 带这一份: 闭包类**由 sema 在 lowering 调用者的
    /// 函数体时才合成**, 而 `x` 一旦作为**模板实参**出现 (`f (x)`), native 会在
    /// 调用者**之前**物化 `f<闭包>` 的实例体 —— 那时 sema 还没有这个类, 实例体里
    /// `predicate (…)` 的成员查找必然落空。native 在这里记下签名, sema 在第二遍
    /// 之前据此预登记闭包类与 `operator()` 声明, 实例体与调用者共用同一个 ClassId。
    pub lambda_closures: std::collections::HashMap<String, LambdaClosureSig>,
    /// D(cc1-lambda-arg): 真正被 native 当**模板实参类型**用过的闭包名集合
    /// (见 [`Self::lambda_closures`])。只有这一批需要预登记 —— 其余 lambda 仍走
    /// 「lowering 时现铸 `__dcc_lambda_N`」的旧路, 模板体内多实例化的 lambda 因此
    /// 不会互相撞名。
    pub lambda_escaping: std::collections::HashSet<String>,
}

/// D(cc1-lambda-arg): 一枚 lambda 的闭包签名 —— 预登记 `operator()` 声明所需的最小
/// 事实 (形参表 / 尾置返回类型 / `mutable`)。由 native 在推导 `auto x = <lambda>` 时
/// 抄进 [`TemplateRegistry::lambda_closures`]。
///
/// 没有尾置返回类型的 lambda 记 `ret = None`: 返回类型要等 sema 从体里推导,
/// 预登记时答不出 —— 那类 lambda 作为模板实参仍会**如实拒绝**, 不猜。
#[derive(Debug, Clone)]
pub struct LambdaClosureSig {
    pub params: Vec<MangleType>,
    pub ret: Option<MangleType>,
    pub is_mutable: bool,
}

/// 取限定名的**末段** (`std::vector` -> `vector`); 无 `::` 时原样返回。
///
/// D292: AST 里模板名**如实携带书写的那段命名空间前缀** (parser 不再剥), 所以
/// 「按某个已知类型名判定」的下游必须用本函数取末段再比, 否则 `std::T` 与 `T`
/// 两种书写只认一种。名字归一 ([`TemplateRegistry::canonical_name`]) 同样按这条
/// 短名对齐两种书写 —— 两者职责不同: 前者是「这个类型是不是它」, 后者是
/// 「这两个书写是不是同一个实体」。
pub(crate) fn short_name(name: &str) -> &str {
    name.rsplit("::").next().unwrap_or(name)
}

/// D595 [basic.lookup.unqual]/1: 一条**书写限定名**的词法外层链 (由内到外, 末尾恒为
/// 全局作用域 `""`)。`"ns::a::C"` → `["ns::a", "ns", ""]`；`"C"` → `[""]`。
///
/// 纯文本函数, 不查任何表 —— 它是 [`TemplateRegistry::class_outer_scopes`] 建表时与
/// [`TemplateRegistry::const_scope_chain`] 读数时共用的**同一条**展开规则, 于是「登记时
/// 记的外层」与「查找时走的外层」不可能各算一份。
pub(crate) fn outer_chain_of_written(name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = name;
    while let Some(i) = cur.rfind("::") {
        let outer = &cur[..i];
        if !outer.is_empty() {
            out.push(outer.to_string());
        }
        cur = outer;
    }
    out.push(String::new());
    out
}

/// D101: 前置声明类模板的元信息 (键是 parser 剥掉命名空间前缀后的**末段裸名**).
///
/// 记录形参元数与声明它出现的命名空间前缀集合, 让 sema `convert_type` 的兜底
/// 只在**实参个数合法**且**该裸名在本 TU 内唯一对应一个类模板**时才登记不完整
/// 特化, 否则维持干净硬错: 前者堵 M-1 (元数写错被静默接受), 后者堵 M-2
/// (`a::X<int>` 与 `b::X<int>` 塔成同一 ClassId 的静默错类型身份).
#[derive(Debug, Clone, Default)]
pub struct FwdClassTemplate {
    /// 使用点最少实参个数 (无形参默认值的形参数; 含变参时 0)
    pub required: usize,
    /// 使用点最多实参个数 (形参总数; 含变参时 `usize::MAX`)
    pub total: usize,
    /// 声明该裸名时出现的命名空间前缀集合 ("" = 全局). `len() > 1` 表示同裸名
    /// 跨命名空间歧义, 不得放行.
    pub prefixes: Vec<String>,
    /// D106: 前置声明**形参名 -> 默认模板实参** (仅收录带默认的那些).
    ///
    /// [temp.param]: 默认模板实参可写在声明或定义 (一处即可), 一旦给出即对该
    /// 模板后续所有使用点生效. GCC 惯用法 (`wide-int.h:351
    /// `template<bool SE, bool HDP = true> class wide_int_ref_storage;`` 前置声明
    /// 带默认、:1057 的定义省略) 里前置声明走 D101 自指占位分支从不 `register`,
    /// 默认在此被丢弃; 真正 `register` 定义时据本字段把默认并回形参表, 否则
    /// `wide_int_ref_storage<false>` 这类少给实参的使用点凑不齐形参、误报
    /// deduction 失败. 详见 [`TemplateRegistry::apply_fwd_defaults`].
    pub defaults: Vec<(String, MangleType)>,
    /// D374: 与 [`Self::defaults`] **同一条声明**的形参名 (书写序, 未命名形参为空串).
    ///
    /// `defaults` 里的表达式是按这条声明的形参名写的, 所以代入它们也必须用同一份
    /// 名字表. 以前这里只有「默认段的名字」(即 `defaults` 的键) 与一个「必填段至多
    /// 一个形参」的猜测: `template <typename T1, typename T2,
    /// enum precision_type P1 = int_traits<T1>::precision_type, ...> struct
    /// binary_traits;` (`gcc/wide-int.h:432`) 必填段有两个, 默认式同时提到 T1/T2,
    /// 猜测被整段放弃 —— 默认补不齐 ⇒ 实参停在 2 段 ⇒ 段数不符 ⇒ 偏特化永不命中
    /// ⇒ 主模板又只有前置声明 (`find` 为空) ⇒ 实例化返回 None. 名字是声明上现成的
    /// 事实, 没有理由去猜.
    pub param_names: Vec<String>,
    /// 这条声明本身给出的完整形参元数据; 非类型形参的校验只读这里的事实,
    /// 不从默认实参或实参书写反推形参种类.
    pub params: Vec<TemplateParam>,
}

impl FwdClassTemplate {
    /// 累计一条前置类模板声明: 刷新元数与默认实参表, 并把命名空间前缀并入集合
    /// (同前缀重复声明 = 头文件重 include, 幂等).
    pub fn note(
        &mut self,
        prefix: &str,
        required: usize,
        total: usize,
        defaults: Vec<(String, MangleType)>,
        param_names: Vec<String>,
        params: Vec<TemplateParam>,
    ) {
        self.required = required;
        self.total = total;
        // 名字与默认必须**同源**: 只保留一份彼此对得上的 (名字表 + 默认表)。后一条
        // 不带默认的重新声明不动前者 —— 默认实参一经声明就对后续所有声明生效
        // ([temp.param]/12), 按声明覆盖会把它们丢掉。
        if !defaults.is_empty() || self.param_names.is_empty() {
            self.param_names = param_names;
            self.defaults = defaults;
            self.params = params;
        }
        if !self.prefixes.iter().any(|p| p == prefix) {
            self.prefixes.push(prefix.to_string());
        }
    }

    /// 该裸名是否在本 TU 内唯一对应一个类模板 (无跨命名空间歧义).
    pub fn unambiguous(&self) -> bool {
        self.prefixes.len() <= 1
    }

    /// 使用点实参个数是否落在合法元数区间.
    pub fn arity_ok(&self, n: usize) -> bool {
        self.required <= n && n <= self.total
    }
}

/// 把 MangleType 编码为实例化缓存 key (与 C 标识符命名一致)
pub fn type_key(ty: &MangleType) -> String {
    match ty {
        MangleType::Void => "void".into(),
        MangleType::Bool => "bool".into(),
        MangleType::Char => "char".into(),
        MangleType::Schar => "schar".into(),
        MangleType::Uchar => "uchar".into(),
        MangleType::Short => "short".into(),
        MangleType::Ushort => "ushort".into(),
        MangleType::Int => "int".into(),
        MangleType::Uint => "uint".into(),
        MangleType::Long => "long".into(),
        MangleType::Ulong => "ulong".into(),
        MangleType::LongLong => "llong".into(),
        MangleType::UlongLong => "ullong".into(),
        MangleType::Int128 => "int128".into(),
        MangleType::UInt128 => "uint128".into(),
        MangleType::Complex(t) => format!("complex_{}", type_key(t)),
        MangleType::Wchar => "wchar".into(),
        MangleType::Char16 => "char16".into(),
        MangleType::Char32 => "char32".into(),
        // D487: 独立实例化键 —— `X<std::nullptr_t>` 与 `X<void*>` / `X<int>` 是
        // 三个不同的特化, 折进任一邻居就是选错支。
        MangleType::NullPtr => "nullptr_t".into(),
        MangleType::Float => "float".into(),
        MangleType::Double => "double".into(),
        MangleType::LongDouble => "ldouble".into(),
        // D276: `to_cv` 必须进身份键。D87 把 cv 加进类型模型时这里仍是 `..` 丢弃它,
        // 于是 `const S *` 与 `S *` 得到同一个 key / 同一个实例名 (实测
        // /tmp/d275/{p3,k1}.cpp: 两个不同的 C++ 类型发同一枚实例, 取值层面
        // dcc 给特化的 2 而 g++ 给主模板的 1 —— 静默错值, 红线)。
        // 编码口径由 [`CvBits::key_tag`] 独写一份; 无限定是空串, 故既有键逐字不变。
        MangleType::Pointer { to_cv, to: t } => format!("p_{}{}", to_cv.key_tag(), type_key(t)),
        // D317: 对象自身的顶层 cv 进身份键 —— `is_same<int, decltype(c)>` 的
        // `const int` 必须与 `int` 分得开, 否则 `<T,T>` 偏特化被静默选中。
        // 前缀 `q_` 与 `p_`/`r_`/`rr_` 同式; 无限定走 [`MangleType::qualified`]
        // 的归一, 根本不会构造出这一层 (既有键逐字不变)。
        MangleType::Qualified { cv, to: t } => format!("q_{}{}", cv.key_tag(), type_key(t)),
        MangleType::Reference { to_cv, to: t } => format!("r_{}{}", to_cv.key_tag(), type_key(t)),
        // D311: 实例化键必须分得出 `T&` 与 `T&&` —— 折成同一个 key 就是**同一层**的
        // 同一个症状 (`vector<int&>` 与 `vector<int&&>` 会共用一枚实例化类, 成员类型
        // 静默取到另一支)。前缀取 Itanium 的右值引用码 `O` 的形状 → `rr_`, 与既有
        // `r_` / `p_` 同式, 且 `rr_` 与 `r_` 互不为前缀歧义 (`r_` 后紧跟 cv 标签或
        // 内层键, `rr_` 后紧跟 `r` 之外的字符不可混淆: `rr_X` 与 `r_r_X` 可辨)。
        MangleType::RvalueReference { to_cv, to: t } => {
            format!("rr_{}{}", to_cv.key_tag(), type_key(t))
        },
        // [dcl.type.elab] + [temp.type]/1: elaborated-type-specifier 的 tag 关键字
        // (`struct S` / `union U` / `enum E` / `class C`) 只是语法修饰, 不进类型身份 ——
        // `array_slice<const struct S *const>` 与 `array_slice<const S *const>` 是同一枚
        // 实例。不剥时实例名带空格 (`…_q_c_p_c_struct S`), 与登记端 (`fold_arg` 已剥
        // tag) 算出两个名字: 字段类型停在 sema 前向登记的那一枚, 它的构造候选集为空
        // ⇒ `no matching function for call to '__dcc_template_array_slice_…'(…)`
        // (GCC `langhooks.h:552` 的 `array_slice<const struct scoped_attribute_specs
        // *const>` 正是这一形, c-lang.cc 的 dynamic initialization 首错)。
        MangleType::Class(n) => {
            let bare = crate::cpp::sema::elaborated_tag_name(n).unwrap_or(n);
            bare.replace("::", "_")
        },
        MangleType::Template { name, args } => {
            let flat_name = name.replace("::", "_");
            let mut s = format!("t_{}", flat_name);
            for a in args {
                s.push('_');
                s.push_str(&type_key(a));
            }
            s
        },
        MangleType::TplMember { name, args, tail } => {
            let flat_name = name.replace("::", "_");
            let mut s = format!("tm_{}", flat_name);
            for a in args {
                s.push('_');
                s.push_str(&type_key(a));
            }
            // D212: 链上的**每个**链接都进 key, 逐段同形 (段名 + 它自己的实参表)。
            // 旧的三槽模型只能编码头段与末段, 中间段 (`traits<int>::init_cast<long>`
            // 的 `init_cast<long>`) 在身份里根本不存在 —— 于是深度不同的两条链可以
            // 塔成同一个 key, 正是本项目红线禁止的静默错值形状。
            // 一段链 (绝大多数既有形态) 的编码结果与改前**逐字一致**, 因此实例缓存
            // 键、符号名、既有期望都不动。
            for link in tail {
                s.push('_');
                s.push_str(&link.name);
                // D169: 成员别名模板的实参表参与 key: `type<int,char>` 与
                // `type<char,int>` 是两个不同的类型身份, 塌成同 key 会静默错值。
                for a in &link.args {
                    s.push_str("::");
                    s.push_str(&type_key(a));
                }
            }
            s
        },
        // 模板模板参数符号
        MangleType::TemplateParam(sym) => {
            format!("tt_{}", sym.0.replace("::", "_"))
        },
        // 参数包展开 - 将包内类型都转换为 key 并连接
        MangleType::VariadicPack(packed) => {
            let mut s = String::from("pack_");
            packed.iter().for_each(|t| {
                s.push('_');
                s.push_str(&type_key(t));
            });
            s
        },
        // 非类型实参 key `n<值>` (n0/n1/n42); 偏特化 pattern
        // 字面量 (true/false/整数) 由 pick_partial 解析后与之比较
        MangleType::Array(t, n) => format!("arr{}_{}", n, type_key(t)),
        // 边界的**类型键**用 `ArrayBound::key` (带判别式): 依赖边界 `Dep("N")` 与写了
        // `N` 的显式边界 `Deferred("N")` 语义不同, 不许塌成同一个实例 key。
        MangleType::ArrayDyn(t, sz) => format!("arrdyn_{}_{}", sz.key(), type_key(t)),
        // 函数类型 key: 保留完整签名，使 `void(*)(int)` 与
        // `void(*)(long)` 不会撞同一个实例化缓存 key。
        MangleType::Function { ret, params } => {
            let mut s = format!("fn_{}", type_key(ret));
            for p in params {
                s.push('_');
                // [dcl.fct]/5: 形参对象的顶层 cv 不进函数类型身份。
                s.push_str(&type_key(p.strip_fn_param_top_cv()));
            }
            s
        },
        // D215: 成员指针**类型** key。三段 (所指类 / 所指签名 / 函数 cv) 全进 key:
        // `int (A::*)()` 与 `int (A::*)() const`、`int (A::*)()` 与 `int (B::*)()`
        // 是两个不同类型 ([dcl.mptr]/3), 塌成同一个实例键就是静默错值。
        MangleType::MemberPointer {
            class,
            pointee,
            fn_cv,
        } => {
            format!("mp_{}{}_{}", fn_cv.sig_suffix(), type_key(class), type_key(pointee))
        },
        // D215: 成员指针**实参** `&C::m` 的 key。身份是「哪个类的哪个成员」——
        // 成员名必进 key (否则 `&A::f` 与 `&A::g` 同一个实例); 已解析的签名**也**
        // 进 key, 用来区分重载成员 (`&A::f(int)` vs `&A::f(char*)`)。签名尚未解析
        // (依赖上下文 `&T::f`) 时以 `u` 结尾, 与「已解析但无参」的可辨。
        MangleType::MemberPtrConst {
            class,
            member,
            pointee,
            fn_cv,
        } => {
            let mut s = format!(
                "mpc_{}{}_{}",
                fn_cv.sig_suffix(),
                type_key(class),
                member.replace("::", "_")
            );
            match pointee {
                Some(p) => {
                    s.push('_');
                    s.push_str(&type_key(p));
                },
                None => s.push_str("_u"),
            }
            s
        },
        MangleType::NonType(v) => format!("n{}", v),
        // [temp.dep.constexpr]: 未折叠的依赖非类型子式。操作数名进入 key,
        // 保证 `!is_pointer<T*>::value` 与 `is_pointer<T*>::value` 不是同一个实例。
        MangleType::NtExpr(op, operands) => {
            let mut s = format!("nt_{}", op.key());
            for a in operands {
                s.push('_');
                s.push_str(&type_key(a));
            }
            s
        },
        MangleType::Ellipsis => "ellipsis".into(),
        MangleType::Auto => "auto".into(),
        MangleType::DecltypeAuto => "decltype_auto".into(),
        // D310: 键里带**操作数原文** (与 `ArrayBound::key` 同一口径): 两个不同的
        // decltype 操作数不许塌成同一个实例化 key。非字母数字归一化只为能进 C 标识符,
        // 注入性仍由原文承担。
        MangleType::DecltypeOf(d) => {
            let mut s = String::from("decltype_");
            for c in d.text.chars() {
                s.push(if c.is_ascii_alphanumeric() { c } else { '_' });
            }
            s
        },
    }
}

/// D2xx: 类型/实参形态里是否**残留**这些模板形参名 (`Class(形参名)` 叶子, 或
/// 限定名 `Class("T::x")` 的首段)。
///
/// 用于默认实参代入后的自检: [`substitute_type`] 只能代进**已绑定**的形参, 剩下
/// 的形参名意味着这份默认在当前语境求不出值 —— 调用方必须拒绝补齐 (宁可干净硬错,
/// 绝不把未代入的形参名当成实参塞进实例 key)。递归覆盖所有能装下子实参的形状。
fn mentions_params(ty: &MangleType, names: &[String], depth: u32) -> bool {
    if names.is_empty() || depth >= MAX_FOLD_DEPTH {
        return false;
    }
    let rec = |t: &MangleType| mentions_params(t, names, depth + 1);
    match ty {
        MangleType::Class(n) => {
            let head = n.split("::").next().unwrap_or(n);
            names.iter().any(|p| p == n) || names.iter().any(|p| p == head)
        },
        MangleType::Template { name, args } => {
            names.iter().any(|p| p == name) || args.iter().any(rec)
        },
        MangleType::TplMember { name, .. } => {
            // 短名口径与 `Class(_)` 一支保持一致 (限定头名的首段)。
            let head = name.split("::").next().unwrap_or(name);
            names.iter().any(|p| p == name)
                || names.iter().any(|p| p == head)
                // D212: 链上**每一段**的实参表都要查 (`traits<C>::init_cast<T>::type`
                // 的依赖性同时来自 C 与 T), 口径由 `tpl_all_args` 这唯一入口给出。
                || ty.tpl_all_args().into_iter().flatten().any(&rec)
            // 链接名是**类作用域**里的名字 ([temp.dep.type]/5), 不是形参:
            // `poly_int_traits<T1>::is_poly` 的 `is_poly` 与主模板形参同名只是巧合,
            // 把它当未绑定形参会让默认实参 `bool is_poly = poly_int_traits<T1>::is_poly`
            // 永远求不出来 (if_nonpoly 那一族)。形参引用只可能出现在头名 / 头实参 /
            // 链接实参上, 上面三条已覆盖。
        },
        MangleType::Pointer { to, .. }
        | MangleType::Reference { to, .. }
        // D311: 残留形参名的自检与引用种类无关 (`T&&` 里的 `T` 一样是未代入的形参)。
        | MangleType::RvalueReference { to, .. } => rec(to),
        MangleType::Array(t, _) | MangleType::ArrayDyn(t, _) => rec(t),
        MangleType::Complex(t) => rec(t),
        MangleType::VariadicPack(p) => p.iter().any(rec),
        MangleType::Function { ret, params } => rec(ret) || params.iter().any(rec),
        MangleType::NtExpr(_, operands) => operands.iter().any(rec),
        MangleType::Qualified { to, .. } => rec(to),
        _ => false,
    }
}

/// D2xx: 模式段 → 与**主模板形参下标**对齐的伪实参 (给 [`substitute_type`] 代入
/// 默认式用)。`Formal(n)` 用 `Class(n)` (n 是模式自己的形参名, 代进去后原样留在
/// 结果里, 再由 [`TemplateRegistry::pad_pattern_args`] 整段换回那一模式段);
/// `Concrete(k)` 用 `Class(k)` (`k` 已是 `type_key` 形态, 比回来同口径);
/// `Const(v)` 用 `NonType(v)`。其余段 (`Ptr`/`Ref`/`Spec`) 给不出与下标对齐的类型,
/// 以 `Auto` 占位 —— 补齐结果里残留 `Auto` 即拒绝。
fn pattern_arg_pseudo(p: &PatternArg) -> MangleType {
    match p {
        PatternArg::Formal(n) => MangleType::Class(n.clone()),
        PatternArg::Concrete(k) => MangleType::Class(k.clone()),
        PatternArg::Const(v) => MangleType::NonType(*v),
        _ => MangleType::Auto,
    }
}

/// D2xx: 模式里已出现的**形参名**集合 (判定补齐出来的默认是否还挂着未定的形参)。
fn pattern_formal_names(pats: &[PatternArg]) -> Vec<String> {
    pats.iter()
        .filter_map(|p| match p {
            PatternArg::Formal(n) => Some(n.clone()),
            // D334: `Nrest...` 同样是模式里已出现的形参名, 补齐默认实参时
            // 必须看得见它, 否则会把「挂着未定形参」的默认式误判为可用。
            PatternArg::Pack(inner) => match &**inner {
                PatternArg::Formal(n) => Some(n.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// 实例化生成名的前缀 ([`instantiated_class_name`] 与 [`nested_instance_name`] 共用)。
const INSTANCE_NAME_PREFIX: &str = "__dcc_template_";

/// 这个名字是不是**实例化生成**的类名 (而非源码里写的名字)。
///
/// 需要它是因为「实例体里的嵌套类已被改名成 [`nested_instance_name`]」这条规则只对
/// 生成的类成立: 普通类 `struct Outer { struct Outer_inner {}; }` 里按 `inner` 查找
/// 必须**不**命中 `Outer_inner` (那是两个不同的实体, [compat]/2 的同一性看的是
/// 声明, 不是拼写的巧合)。
pub fn is_instance_class_name(name: &str) -> bool {
    name.starts_with(INSTANCE_NAME_PREFIX)
}

/// 实例化后的类名：`Box<int>` → `__dcc_template_Box_int`
/// 必须与 lower.rs `mangle_to_c` 的 Template 分支一致.
pub fn instantiated_class_name(name: &str, args: &[MangleType]) -> String {
    // Expand any variadic packs first
    let expanded_args = merge_expanded_args(args);

    // Flatten namespace qualifiers: std::vector -> std_vector
    let flat_name = name.replace("::", "_");
    let mut s = format!("{INSTANCE_NAME_PREFIX}{flat_name}");
    for a in &expanded_args {
        s.push('_');
        // D203: 嵌套的 `Template` 实参必须按**实例名**形态编码, 与「该实参已被登记为
        // `Class(__dcc_template_…)` 之后」(`replace_template_type` / `fold_arg` 折出
        // 的那一形) 完全一致 —— 否则同一个特化在「引用点」算出 `t_<…>`、在「登记端」
        // 算出 `__dcc_template_<…>`, 两枚名字对不上 ⇒ 成员查找断链 (`member 'getp'
        // not found`) 与 `invalid use of incomplete type`, GCC `mem-stats.h` 的
        // `mem_alloc_description<T>` 用 `hash_map<const void*, mem_usage_pair<T>>` 作成员
        // 正是这条 (嵌套 `mem_usage_pair<int>` 在两侧拼出不同键)。
        s.push_str(&nested_arg_key(a));
    }
    s
}

/// D203: 嵌套 `Template` 实参的键编码 —— 与 [`instantiated_class_name`] 同一形状
/// (`__dcc_template_<name>_<args>`), 不再走 [`type_key`] 的 `t_` 前缀。这样「引用点」
/// 与「登记端」对同一个嵌套特化算出同一个名字, 成员查找与实例完整性才对得上
/// (GCC `mem-stats.h` 的 `mem_alloc_description<T>` 用 `hash_map<const void*,
/// mem_usage_pair<T>>` 作成员即依赖这一致性)。
fn nested_arg_key(a: &MangleType) -> String {
    match a {
        MangleType::Template { name, args } => instantiated_class_name(name, args),
        _ => type_key(a),
    }
}

/// D599: 依赖型限定类型 id (`poly_coeff_traits<C,…>::init_cast<unsigned>::type`)
/// 在定义期折不开时, 用这个名字登记成**不完整类**占位 —— 与 [`instantiated_class_name`]
/// 同一口径 (摊平 `::`、只拼合法 C 标识符字符、前缀 `__dcc_template_`), 并把尾段每一跳的
/// `name` 与实参 key 串上去, 保证「不同限定链 → 不同名字 → 不同 ClassId」, 从而保住类型身份。
/// 指针/引用/typedef 到这个占位类都是合法 C, native 后端据此发一条前向声明即可。
pub fn synthetic_qualified_class_name(
    name: &str,
    args: &[MangleType],
    tail: &[TplSegment],
) -> String {
    let mut s = instantiated_class_name(name, args);
    for seg in tail {
        s.push('_');
        s.push_str(&seg.name.replace("::", "_"));
        for a in &seg.args {
            s.push('_');
            s.push_str(&type_key(a));
        }
    }
    s
}

/// 实例化后的**嵌套类**名：`mp<int>` 里的 `struct he` → `__dcc_template_mp_int_he`。
///
/// D115: 嵌套类在实例里必须拥有**自己**的名字, 既不能沿用源短名 (体内 `he h;` 这类
/// 使用点与实例名对不上, 且同名嵌套类在不同实例间会共用一个符号 = 静默错类型),
/// 也不能塌进外层实例名 (旧实现的现状: `he` 被改名成 `__dcc_template_mp_int`, 与外层
/// 同名碰撞)。命名规则与 [`instantiated_class_name`] 同一 posture: 摊平 `::`、只拼
/// 合法 C 标识符字符, 前缀 = 所属类的实例名 → 天然按实例区分、天然唯一。
pub fn nested_instance_name(owner_inst: &str, nested: &str) -> String {
    format!("{}_{}", owner_inst, nested.replace("::", "_"))
}

/// D617: 实例体里嵌套实体的**源短名** —— 存储名带着上一层实例前缀时剥回来。
///
/// 只在**旧类名本身是实例名**时剥: 上一轮 [`substitute_decl`] 按 [`nested_instance_name`]
/// 把它拼成 `{旧类名}_{源短名}`。源模板 (`c.name = "Box"`) 的嵌套名本来就是源短名,
/// 不许剥 —— 否则 `struct A_x` 写在模板 `A` 里会被误当成嵌套类 `x`
/// ([`is_instance_class_name`] 那段注释的反面理由: 同一性看声明, 不看拼写巧合)。
fn re_base_nested_name<'a>(owner_old: &str, stored: &'a str) -> &'a str {
    if !is_instance_class_name(owner_old) {
        return stored;
    }
    stored
        .strip_prefix(owner_old)
        .and_then(|s| s.strip_prefix('_'))
        .filter(|s| !s.is_empty())
        .unwrap_or(stored)
}

/// D616: **成员类模板**实例的存储名 —— `{所属实例}_{短名}_{实参键}`。
///
/// 类型侧链解析 ([`TemplateRegistry::class_member_class_here`]) 与表达式侧落地
/// ([`InstantiatedPlan`] 的主模板臂) 必须用同一份公式: 同一个 `A<int>::Box<3>`
/// 只许有一个类实体, 否则裸写与限定写会各铸一枚。前缀沿用
/// [`nested_instance_name`] (成员模板实例就是所属实例的嵌套类), 实参键沿用
/// 链解析那一段 (`::` 摊平)。
pub fn nested_template_instance_name(owner_inst: &str, short: &str, args: &[MangleType]) -> String {
    let base = nested_instance_name(owner_inst, short);
    if args.is_empty() {
        return base;
    }
    let key = args
        .iter()
        .map(|a| type_key(a).replace("::", "_"))
        .collect::<Vec<_>>()
        .join("_");
    format!("{base}_{key}")
}

/// 一枚**实例化生成名**里嵌了几层实例化 (`__dcc_template_` 前缀出现的次数)。
///
/// 为什么数前缀而不是递归走 `MangleType`: 摊平后的实例名本身就是「谁是谁的实参」这
/// 个事实的唯一载体 —— [`instantiated_class_name`] 把每个实参的 `type_key` 拼进名字,
/// 而嵌套实例的 `type_key` 又是它自己的实例名, 所以 `vec<vec<int,…>,…>` 在名字里就是
/// 两个前缀。再维护一份「结构化深度」会与这个名字口径漂移 (D213 那条教训: 主路径与
/// 判定路径必须共用同一个取数入口)。
///
/// 用途只有一个: 给实例化工作量设一条**上界** (判据与限额都在
/// [`crate::cpp::template_depth`], 与解析期那条嵌套深度共用同一个数)。D321 实测
/// `gcc/vec.h:1387` 的 `struct alignas (T) U {…}; typedef vec<U, A, vl_embed> …;` 让
/// 每一枚新实例都把自己的名字塞进实参表 ⇒ 名字逐轮变长、实例数无上界 (实测 41k 行的
/// 预处理产物爬到 2666 MB 仍未收敛)。这类自增殖形状必须**先报错再爆内存**。
pub fn instance_name_depth(name: &str) -> u32 {
    let bytes = name.as_bytes();
    let pat = INSTANCE_NAME_PREFIX.as_bytes();
    if bytes.len() < pat.len() {
        return 0;
    }
    let mut n = 0u32;
    let mut i = 0usize;
    while i + pat.len() <= bytes.len() {
        if &bytes[i..i + pat.len()] == pat {
            n += 1;
            i += pat.len();
        } else {
            i += 1;
        }
    }
    n
}

// ===== G12: Variadic Template Support =====

/// 将单个 MangleType 或 VariadicPack 展开为 Vec<MangleType>
pub fn expand_pack(ty: &MangleType) -> Vec<MangleType> {
    match ty {
        MangleType::VariadicPack(packed) => packed.clone(),
        other => vec![other.clone()],
    }
}

/// 合并多个类型的包展开 (处理 `args...` 在实参列表中的情况)
pub fn merge_expanded_args(args: &[MangleType]) -> Vec<MangleType> {
    args.iter().flat_map(expand_pack).collect()
}

impl TemplateRegistry {
    /// 从 TemplateArgs 构造 TemplateDecl (解析阶段收集用)
    pub fn decl_from(
        targs: &TemplateArgs,
        requires: &Option<String>,
        decl: CppDecl,
    ) -> Option<TemplateDecl> {
        let name = match &decl {
            CppDecl::Class(c) => c.name.clone(),
            CppDecl::FreeFn { name, .. } => name.clone(),
            // D251: 成员函数模板也是**函数模板** ([temp.decls]/1.2: 成员函数模板的
            // 声明在类体内, 定义可以在类外), 以前只认 Class/FreeFn 两支, 于是
            // `struct va_heap { template<typename T> static void reserve (…) }`
            // (gcc/vec.h:282) 连同它的类外定义 (`va_heap::reserve`, vec.h:304) 都
            // 根本不进注册表, 限定调用点也就无从推导。名字要按**限定**口径登记
            // (`class` 字段就是所属类): 类内声明与类外定义于是同一个键, 后到的
            // 定义覆盖前到的声明 (同一 fingerprint, 见 `register_with_prefix`)。
            CppDecl::MemberFn { class, name, .. } => {
                if class.is_empty() {
                    name.clone()
                } else {
                    format!("{}::{}", class, name)
                }
            },
            // D413 [temp.decls]/1.2: **构造函数模板**同样是函数模板。以前 `decl_from`
            // 只认 Class/FreeFn/MemberFn 三支，于是
            // `struct storage { template <typename T> storage (const T &x); }`
            // （gcc/wide-int.h:1070/1088 的 `wide_int_ref_storage` / `generic_wide_int` 正是
            // 这一形）在收集端就 `return None` 静默丢掉：sema 的转换构造候选表里永远没有它，
            // 标量→类初始化只能撞 `conversion from 'int' to non-scalar type`。
            // 候选身份按**限定类名 + 固定短名 `ctor`** 登记：同一类的多条构造模板共享一个
            // 候选名（[over.load] 的「名字 + 函数类型」口径），类内声明与类外定义于是同一
            // 指纹、后到的定义覆盖前到的声明（与 MemberFn 那一支同法）。
            // 名字里带 `ctor` 这个哨兵而不是真构造名，是为了让它**不可能**落进函数调用的
            // 候选集（[`Self::call_candidates_named`] 只收 FreeFn/MemberFn），构造那条轴
            // 用自己的候选表 [`Self::ctor_candidates_of`]。
            CppDecl::Ctor { class, .. } => {
                if class.is_empty() {
                    "ctor".to_string()
                } else {
                    format!("{}::ctor", class)
                }
            },
            // D374 [over.match.oper]/1 + [temp.decls]/1.2: **非成员运算符模板**同样是
            // 函数模板, 它必须进重载候选集 —— 否则 `mode_to_bits () * 8` 这类
            // 「类 × 标量」的运算在 sema 只剩内建候选, 报
            // `cannot convert '<类>' to 'int' in built-in operator operand`。
            // 名字与普通运算符符号同一真源 (`operator` + `identity_suffix`, 见
            // sema 的 `build_class_member` / `try_binary_operator_overload`)。
            // 成员运算符模板 (`class: Some`) 不在此列: 它的身份是所属类的成员,
            // 由类实例化随体携带 (`substitute_decl`), 不能当自由函数单态化。
            CppDecl::OperatorFn {
                class: None, op, ..
            } => {
                format!("operator{}", op.identity_suffix())
            },
            _ => return None,
        };
        // Determine which params are packs
        let is_variadic_param: Vec<bool> = targs.params.iter().map(|p| p.is_pack).collect();

        Some(TemplateDecl {
            name,
            param_names: targs.params.iter().map(|p| p.name.clone()).collect(),
            defaults: targs.params.iter().map(|p| p.default.clone()).collect(),
            requires: requires.clone(),
            decl,
            is_variadic_param,
            template_params: targs.params.clone(),
            fn_param_defaults: targs.fn_param_defaults.clone(),
            anchor: usize::MAX,
            explicit_spec_args: None,
            deduction_params: None,
        })
    }

    /// 检查 template 是否包含 variadic pack params
    pub fn has_variadic(&self) -> bool {
        self.templates
            .iter()
            .any(|t| t.is_variadic_param.iter().any(|&p| p))
            || self.partials.iter().any(|p| p.pattern_text.contains("..."))
    }

    /// resolve args when variadic packs are involved.
    ///
    /// 已废弃 —— 包形参的吃实参规则并入 `resolve_args` (真正的根因位置:
    /// 它之前无条件 `args.to_vec()` 旁路了默认实参填充与 `requires` 求值, 并以
    /// `has_variadic()` 这个**全局开关**影响所有模板, 一个变参声明就会把整仓库
    /// 实参解析降级到那条简化路径).
    #[deprecated(note = "use resolve_args, it is pack-aware now")]
    pub fn resolve_args_with_variadic(
        &self,
        td: &TemplateDecl,
        args: &[MangleType],
    ) -> Option<Vec<MangleType>> {
        self.resolve_args(td, args)
    }

    /// D106: 把**前置声明**上给出的默认模板实参并回**定义**的形参表。
    ///
    /// [temp.param]: 默认模板实参写在声明或定义 (不必两处都写), 一旦在某个声明
    /// 上给出即对该模板后续所有使用生效. GCC 惯用法 (如 `wide-int.h` 的
    /// `template<bool SE, bool HDP = true> class wide_int_ref_storage;` 前置声明
    /// 带默认、:1057 定义省略) 里, 前置声明走 D101 的自指占位分支从不 `register`,
    /// 其默认被丢弃; 定义那份形参表没有默认 -> `wide_int_ref_storage<false>` 这类
    /// 少给实参的使用点凑不齐形参, 误报 deduction 失败. 这里在真正 `register`
    /// 定义时, 按形参**位置**从 `fwd_class_templates` 把默认并回 (D448: 名字可以不同, 位置
    /// 才是同一枚形参; 并回时把默认式里的原形参名逐格换成本声明的名字):
    /// 仅同命名空间前缀
    /// (绝不跨命名空间串味), 仅填定义自己缺失的位置 (绝不覆盖定义已给出的默认),
    /// 仅作用于类模板 (函数模板与同名前置类模板不得互相污染).
    ///
    /// 已知局限 (保守假阴性、非静默错值): `fwd_class_templates` 只按**末段裸名**
    /// 建键 (承 D101: 该键同时服务 sema `convert_type` 兜底, 使用点在 parser 剥掉
    /// 命名空间前缀后也是裸名). 故同裸名跨命名空间 (`a::W` + `b::W`) 时两侧共用
    /// 一个条目、`unambiguous()` 为假 -> 本函数**对两侧都不并默认**: 本应被 D106 放
    /// 行的 `a::W<false>` 也回退为干净硬错 (凑不齐形参 -> deduction 失败). 这是「宁可
    /// 拒绝也不错值」方向的保守假阴性, 相对 D106 之前 (`a::W` 本就编译失败) 非回归;
    /// 根子是 parser 剥命名空间前缀的系统性局限 (D101 已记), 彻底消除需改 parser 限
    /// 定名处理, 属独立站. 真实 `wide-int.h` 场景裸名唯一、前缀单值, 不触发此局限.
    fn apply_fwd_defaults(&self, td: &mut TemplateDecl) {
        // 只对类模板并默认: 前置类模板的默认不得误并到同名函数模板上.
        if !matches!(td.decl, CppDecl::Class(_)) {
            return;
        }
        let (def_prefix, short) = match td.name.rfind("::") {
            Some(pos) => (td.name[..pos].to_string(), td.name[pos + 2..].to_string()),
            None => (String::new(), td.name.clone()),
        };
        let Some(fwd) = self.fwd_class_templates.get(&short) else {
            return;
        };
        // 前置声明没给出任何默认 -> 无事可做 (也省去下面按名 `find` 的空遍历).
        if fwd.defaults.is_empty() {
            return;
        }
        // 命名空间护栏 (堵静默错值): `fwd_class_templates` 只按**末段裸名**建键,
        // 同裸名跨命名空间 (`a::W` 与 `b::W`) 共用一个条目、`defaults` 会被后一
        // 条 `note` 覆盖. 若不加约束就把这份默认并到另一个命名空间的定义上,
        // 会把 `b::W<false>` (本无默认、应报错) 静默代入 `a::W` 的默认 -> 错接
        // 受. 因此仅当该裸名**在本 TU 内唯一对应一个命名空间** (`unambiguous`) 且
        // 那个前缀就是定义自己的前缀时, 才并默认; 否则维持定义自身声明 (不串味).
        if !fwd.unambiguous() {
            return;
        }
        if fwd.prefixes.first().map(|p| p.as_str()) != Some(def_prefix.as_str()) {
            return;
        }
        // D448: 默认模板实参属于**模板实体**, 而式子里写的形参名属于**它那一条声明**。
        // [temp.param]/12 允许声明与定义各用不同的形参名 (形参的身份是**位置**, 不是名字),
        // GCC 惯用法就是这一形: `gcc/hash-table.h:34825`
        // `template<typename Key, typename Value,
        //   typename Traits = simple_hashmap_traits<default_hash_traits<Key>, Value>> class hash_map;`
        // 带默认, 而 :35471 的定义把**第一形参改名**成 `KeyId` 且不再写默认:
        // `template<typename KeyId, typename Value, typename Traits> class hash_map {…}`。
        // 按名并默认 (旧实现) 于是两件事同时做错:
        //   * 默认被放到 `td.param_names` 里**同名**的那一格 —— 改名那一格永远拿不到默认,
        //     使用点少一段实参 (`M<int, char>` 凑不齐三段 -> deduction 失败硬错);
        //   * 就算放对了格, 式子里的 `Key` 在定义的形参表里根本不存在, 代入时没人替换它,
        //     实例名里留下裸形参名 `…_default_hash_traits_Key_…` —— 这枚类型在符号表里
        //     必然不存在, 于是「已存在的实例」被判 incomplete
        //     (实测 ht2.cpp: `type trait requires a complete type: '__dcc_template_hash_map_…
        //     _Key_p_…_hash_entry' is incomplete`)。
        // 判据: 按**位置**放默认, 并把式子里出现的**原声明形参名**逐格换成**本声明同一
        // 位置**的名字 (两边名字都在场且不同才换; 未命名形参不参与改名)。
        let rename: Vec<(String, String)> = fwd
            .param_names
            .iter()
            .zip(td.param_names.iter())
            .filter(|(f, t)| !f.is_empty() && !t.is_empty() && f != t)
            .map(|(f, t)| (f.clone(), t.clone()))
            .collect();
        let (from, to): (Vec<String>, Vec<MangleType>) = rename
            .iter()
            .map(|(f, t)| (f.clone(), MangleType::Class(t.clone())))
            .unzip();
        for (dn, dty) in fwd.defaults.iter() {
            // 这条默认在原声明里占第几格 (原实现按**本声明**的名字比对, 改名那一格即失配)。
            let pos = match fwd.param_names.iter().position(|n| n == dn) {
                Some(p) => p,
                // 原声明没记下名字表 (旧数据 / 未命名形参): 只能退回按名匹配。
                None => match td.param_names.iter().position(|p| p == dn) {
                    Some(p) => p,
                    None => continue,
                },
            };
            // 目标格 = 同一位置; 位置越界 (两份声明形参表元数不一致的畸形输入) 退回按名。
            let target = if pos < td.param_names.len() {
                pos
            } else {
                match td.param_names.iter().position(|p| p == dn) {
                    Some(p) => p,
                    None => continue,
                }
            };
            // 定义已给出该形参默认 -> 不覆盖.
            if td
                .defaults
                .get(target)
                .map(|d| d.is_some())
                .unwrap_or(false)
            {
                continue;
            }
            let d = if rename.is_empty() {
                dty.clone()
            } else {
                substitute_type(dty, &from, &to)
            };
            if let Some(slot) = td.defaults.get_mut(target) {
                *slot = Some(d.clone());
            }
            if let Some(tp) = td.template_params.get_mut(target) {
                if tp.default.is_none() {
                    tp.default = Some(d);
                }
            }
        }
    }

    /// D387 [dcl.fct.default]/4-6: 函数模板的**默认实参写在声明或定义一处即可**,
    /// 且对同一实体的后续声明继续生效。dcc 的单态化产物 (`rename_tpl_fn_inst`) 把
    /// 默认表从**被选中那条** `decl` 上抄下来, 而 `deduce_for_call` 又优先选**有体**
    /// 的那条 (D253) —— GCC 惯用法 `UNARY_PREDICATE neg_p (const T &, signop = SIGNED);`
    /// 加类外/头内定义的写法于是让默认表落在**另一条**候选上, 实例表为空: 修前
    /// 调用点按缺省实参的元数被误拒 (generator 22 枚 TU 的榜首)。
    ///
    /// 因此登记时按 `type_fingerprint` (同一实体, D253 的同一份判据) 把两份默认表
    /// **双向补齐缺位** —— 只填空位, 不覆盖任一侧已给出的默认 ([dcl.fct.default]/6
    /// 禁止重复指定, 那一格本站仍不判), 也不合并不同实体 (指纹不等直接跳过)。
    /// 同一份声明内部的两份捕获 (模板层 `fn_param_defaults` 与 `decl.param_defaults`)
    /// 也互填: 单态化读后者, 元数/补位判据读前者。
    fn absorb_redecl_fn_defaults(&mut self, td: &mut TemplateDecl) {
        if !matches!(td.decl, CppDecl::FreeFn { .. } | CppDecl::MemberFn { .. }) {
            return;
        }
        let fp = td.type_fingerprint();
        let same_name = self.template_indices(&td.name).to_vec();
        for j in same_name {
            if self.templates[j].type_fingerprint() != fp {
                continue;
            }
            let other_table = self.templates[j].fn_param_defaults.clone();
            merge_missing_defaults(&mut td.fn_param_defaults, &other_table);
            if let Some(src) = decl_param_defaults(&self.templates[j].decl).cloned() {
                if let Some(dst) = decl_param_defaults_mut(&mut td.decl) {
                    merge_missing_defaults(dst, &src);
                }
            }
            let td_table = td.fn_param_defaults.clone();
            merge_missing_defaults(&mut self.templates[j].fn_param_defaults, &td_table);
            let td_decl_defaults = decl_param_defaults(&td.decl).cloned().unwrap_or_default();
            if let Some(dst) = decl_param_defaults_mut(&mut self.templates[j].decl) {
                merge_missing_defaults(dst, &td_decl_defaults);
            }
        }
        let table = td.fn_param_defaults.clone();
        if let Some(dst) = decl_param_defaults_mut(&mut td.decl) {
            merge_missing_defaults(dst, &table);
        }
        let decl_defaults = decl_param_defaults(&td.decl).cloned().unwrap_or_default();
        merge_missing_defaults(&mut td.fn_param_defaults, &decl_defaults);
    }

    fn template_indices(&self, name: &str) -> &[usize] {
        self.template_name_indices
            .get(name)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    fn templates_named(&self, name: &str) -> Vec<(usize, &TemplateDecl)> {
        self.template_indices(name)
            .iter()
            .map(|&i| (i, &self.templates[i]))
            .collect()
    }

    pub(crate) fn templates_named_short(&self, name: &str) -> Vec<(usize, &TemplateDecl)> {
        self.template_short_name_indices
            .get(name)
            .map(Vec::as_slice)
            .unwrap_or(&[])
            .iter()
            .map(|&i| (i, &self.templates[i]))
            .collect()
    }

    pub fn has_class_template_exact(&self, name: &str) -> bool {
        self.template_indices(name).iter().any(|&i| {
            let mut d: &CppDecl = &self.templates[i].decl;
            while let CppDecl::Template { decl, .. } = d {
                d = decl;
            }
            matches!(d, CppDecl::Class(_))
        })
    }

    fn has_template_exact(&self, name: &str) -> bool {
        !self.template_indices(name).is_empty()
    }

    fn push_unique_template(&mut self, td: TemplateDecl) -> usize {
        let fp = td.fingerprint();
        if let Some(old_idx) = self.template_fingerprint_indices.remove(&fp) {
            let old = self.templates.remove(old_idx);
            let old_short = short_name(&old.name).to_string();
            for (key, indices) in [
                (old.name.as_str(), &mut self.template_name_indices),
                (old_short.as_str(), &mut self.template_short_name_indices),
            ] {
                let mut empty = false;
                if let Some(slots) = indices.get_mut(key) {
                    if let Some(pos) = slots.iter().position(|&i| i == old_idx) {
                        slots.remove(pos);
                        empty = slots.is_empty();
                    }
                }
                if empty {
                    indices.remove(key);
                }
            }
            for indices in self
                .template_name_indices
                .values_mut()
                .chain(self.template_short_name_indices.values_mut())
            {
                for index in indices {
                    if *index > old_idx {
                        *index -= 1;
                    }
                }
            }
            for index in self.template_fingerprint_indices.values_mut() {
                if *index > old_idx {
                    *index -= 1;
                }
            }
        }
        let index = self.templates.len();
        self.template_name_indices
            .entry(td.name.clone())
            .or_default()
            .push(index);
        self.template_short_name_indices
            .entry(short_name(&td.name).to_string())
            .or_default()
            .push(index);
        self.template_fingerprint_indices.insert(fp, index);
        self.templates.push(td);
        index
    }

    /// 注册模板声明 (重复注册同一模板: 后者覆盖, 便于 stdlib 头重复 include)
    ///
    /// 只对"完全同一模板"去重 (名称 + 形参表 + requires + 函数签名),
    /// 同名但签名不同的**重载函数模板**必须共存, 否则隐式推导时只剩一个候选,
    /// 无法实现"替换失败的候选被静默剔除、其余候选仍可选中"的 SFINAE 语义.
    ///
    /// 返回值 = 本次**真正入表**的那条候选下标 (未登记 / 不是可实例化模板时 `None`),
    /// 供调用方登记候选级锚点 (见 [`TemplateDecl::anchor`])。
    pub fn register(
        &mut self,
        targs: &TemplateArgs,
        requires: &Option<String>,
        decl: &CppDecl,
    ) -> Option<usize> {
        // D204: 形参名是依赖名, 实参折叠不得把它归一成某个同名命名空间类型。
        self.note_formal_names(targs.params.iter().map(|p| p.name.clone()));
        if let Some(mut td) = Self::decl_from(targs, requires, decl.clone()) {
            self.bind_member_template_owner(&mut td, decl);
            self.apply_fwd_defaults(&mut td);
            self.absorb_redecl_fn_defaults(&mut td);
            return Some(self.push_unique_template(td));
        }
        None
    }

    /// D376 [temp.expl.spec]/1.2: 类外定义的**成员模板**
    /// (`wi::int_traits<wide_int_storage>::get_binary_precision`) 是那枚类模板
    /// 特化的成员, 不是自由模板 —— 候选键必须与类内成员模板同一口径
    /// (`register_instance_member_templates` 用的**实例类名**::成员名)。
    /// 否则 `traits<W>::f` 与调用点按实例名 (`__dcc_template_…`) 发起的询问永不
    /// 相等: 推导落空后调用原样交回 sema, 而成员模板在 sema 没有符号, 只能报
    /// `identifier '__dcc_template_…' is not a value` (genattr 实测)。
    fn bind_member_template_owner(&self, td: &mut TemplateDecl, decl: &CppDecl) {
        let CppDecl::MemberFn { class, name, .. } = decl else {
            return;
        };
        let owner = self.member_owner_instance_key(class);
        if std::env::var("DCC_TPL_DEBUG").is_ok() {
            eprintln!("[tpl] d376-bind class={class} owner={owner:?}");
        }
        if let Some(owner) = owner {
            td.name = format!("{owner}::{name}");
        }
    }

    /// 类外成员模板定义 `Tpl<实参>::m` 的宿主类若是**具体的类模板特化**, 给出那枚
    /// 实例类名 (与实例化/查找同一命名规则)。依赖实参 (`Tpl<N>::m`) 与非模板类一律
    /// `None`: 前者归属主模板/偏特化 (`written_spec_args` 已按形参名拒绝), 后者键
    /// 本来就是源类名 (`va_heap::reserve`)。
    fn member_owner_instance_key(&self, class: &str) -> Option<String> {
        let parts = split_qualified_depth0(class);
        let last = *parts.last()?;
        let (base, args_text) = split_template_id_segment(last);
        let args = self.written_spec_args(base, args_text?)?;
        if args.is_empty() {
            return None;
        }
        let qual = if parts.len() > 1 {
            format!("{}::{}", parts[..parts.len() - 1].join("::"), base)
        } else {
            base.to_string()
        };
        self.instance_class_name(&qual, &args)
            .or_else(|| Some(self.declared_instance_name(&qual, &args)))
    }

    /// 注册模板声明, 名字按**书写形态**登记 (有前缀则存限定名)。
    ///
    /// 命名空间里的模板在 AST 里只带短名 (`namespace std { struct is_pointer }`
    /// 类名是 `is_pointer`), 而使用点可能写 `std::is_pointer<T*>::value`, 也可能
    /// 在同一个命名空间里写短名。注册表只能有**一个**实体名: 实例类名与缓存 key
    /// 都由名字派生, 同一声明登记两份就会分裂成两个类型实体。因此这里按声明所在
    /// 命名空间登记一个规范名, 使用点再由 [`Self::canonical_name`] 归一。
    pub fn register_with_prefix(
        &mut self,
        prefix: &str,
        targs: &TemplateArgs,
        requires: &Option<String>,
        decl: &CppDecl,
    ) -> Option<usize> {
        if prefix.is_empty() {
            return self.register(targs, requires, decl);
        }
        // D204: 与 `register` 同一句 —— 这条臂不走 `register`, 形参名必须自己记下。
        self.note_formal_names(targs.params.iter().map(|p| p.name.clone()));
        if let Some(mut td) = Self::decl_from(targs, requires, decl.clone()) {
            if !td.name.contains("::") {
                td.name = format!("{prefix}::{}", td.name);
            }
            self.bind_member_template_owner(&mut td, decl);
            self.apply_fwd_defaults(&mut td);
            self.absorb_redecl_fn_defaults(&mut td);
            return Some(self.push_unique_template(td));
        }
        None
    }

    /// 登记非成员函数模板全特化, 并从签名相同的主模板继承推导信息。
    pub fn register_full_fn_spec(
        &mut self,
        prefix: &str,
        explicit_args: &[MangleType],
        decl: &CppDecl,
    ) -> Option<usize> {
        let targs = TemplateArgs {
            params: vec![],
            fn_param_defaults: vec![],
        };
        let mut td = Self::decl_from(&targs, &None, decl.clone())?;
        if !td.name.contains("::") && !prefix.is_empty() {
            td.name = format!("{prefix}::{}", td.name);
        }
        let spec_signature = free_fn_signature(&td.decl, &[], &[])?;
        let written = self.fold_args(explicit_args);
        let primary = self
            .templates_named(&td.name)
            .into_iter()
            .find_map(|(_, candidate)| {
                if candidate.explicit_spec_args.is_some() {
                    return None;
                }
                let resolved = self.resolve_args(candidate, &written)?;
                let signature =
                    free_fn_signature(&candidate.decl, &candidate.param_names, &resolved)?;
                (signature == spec_signature).then(|| candidate.clone())
            })?;
        let resolved = self.resolve_args(&primary, &written)?;
        td.param_names = primary.param_names.clone();
        td.defaults = primary.defaults.clone();
        td.requires = primary.requires.clone();
        td.is_variadic_param = primary.is_variadic_param.clone();
        td.template_params = primary.template_params.clone();
        td.fn_param_defaults = primary.fn_param_defaults.clone();
        td.explicit_spec_args = Some(resolved);
        td.deduction_params = fn_decl_param_types(&primary.decl);
        self.absorb_redecl_fn_defaults(&mut td);
        Some(self.push_unique_template(td))
    }

    /// 把**使用点写的名字**归一到注册表里的规范名。
    ///
    /// `std::vector<int>` 与 `vector<int>` (`using namespace std` / 命名空间内的
    /// 递归引用) 是同一个类型, 必须得到同一个实例名与同一个缓存 key。归一规则:
    /// - 名字本身就是某个注册项 -> 原样返回;
    /// - 否则按短名找所有注册项, 要求它们**共享同一个命名空间前缀**
    ///   (`std::print` 的多个重载都来自 `std`) -> 归一到 `前缀::短名`;
    /// - 前缀不止一个 (`ns_a::vector` 与 `ns_b::vector`) 时**不猜**: 短名使用点
    ///   本来就不明确, 误归一会把两个不相关模板合并成一个候选集。
    ///
    /// D268 [basic.link]/2-3 + [temp.spec]/4: 一条模板**声明**在一个命名空间作用域
    /// 里只引入一个实体, 它的名字是「声明命名空间链 + 名字」; 使用点的书写形态
    /// (`int_traits<T>` / `wi::int_traits<T>`) 只是同实体的两种**_LOOKUP_**, 不参与
    /// 身份。归一的唯一真值因此是**声明侧**记录的命名空间链, 而不是使用点那条串。
    /// 前缀集合的来源必须是**全部四张声明表**, 少一张就漏:
    ///   * `templates` —— 有体的主模板 (`register_with_prefix` 已按限定名登记);
    ///   * `fwd_class_templates` —— **只有前置声明**的主模板: parser 把它编成自指
    ///     `Typedef` 占位 (D101), 从不 `register`, 于是 `gcc/wide-int.h:427` 的
    ///     `template <typename T> struct int_traits;` 这一族在旧版里对归一**完全
    ///     不可见** —— 实测 (D268) `templates=["wi::uses"]` 而使用点写 `int_traits`
    ///     与 `wi::int_traits`: 两侧都自匹配不了、短名侧又拿不到前缀, 于是
    ///     `__dcc_template_int_traits_int` 与 `__dcc_template_wi_int_traits_int`
    ///     两枚实体各自出生, 派生类按其中一枚命名、基类子句按另一枚命名 →
    ///     `base class '__dcc_template_int_traits_wide_int_storage' not found`
    ///     (generator 18/34 TU 的首错);
    ///   * `partials` / `full_specs` —— 偏特化与显式特化的声明点也携带命名空间链
    ///     (真源里主模板常常只有前置声明, 唯一体就写在这两张表里, 见
    ///     `gcc/poly-int.h:65` 的 `poly_coeff_traits`)。
    ///
    /// 刻意不覆盖的两类 (都是「宁可维持旧行为, 也不静默合并」):
    ///   * **不跨命名空间合并**: 只有当声明侧前缀集合恰好等于一枚**非空**前缀时,
    ///     裸名使用点才归一到它。`a::T` 与 `b::T` 同现 (或全局 `T` 与 `a::T` 同现)
    ///     时前缀集合 size>1, 裸名保持原样、限定名各自自匹配 —— 两条声明身份仍是
    ///     两个实体 (`native.rs` 的
    ///     `d268_same_short_name_in_two_namespaces_stays_two_entities` 守这一条)。
    ///   * **不改写带前缀的使用点**: `want` 非空时只承认它自己就是那条声明前缀,
    ///     绝不把 `a::T` 挪到 `b::T` (与旧版 `[only]` 分支同判据)。
    pub fn canonical_name(&self, name: &str) -> String {
        if self.has_template_exact(name) {
            return name.to_string();
        }
        let short = short_name(name);
        let prefixes = self.declared_prefixes_of(short);
        match prefixes.as_slice() {
            // 声明侧恰好一枚**非空**前缀: 裸名使用点归一到它; 带前缀的使用点必须
            // 自己就是那条声明前缀 (`a::print` 不能归到 `std::print`)。
            [only] => {
                let want = name
                    .strip_suffix(short)
                    .unwrap_or("")
                    .trim_end_matches("::");
                if want.is_empty() && !only.is_empty() {
                    format!("{only}::{short}")
                } else if want.is_empty() {
                    // 声明侧唯一前缀就是全局 —— 使用点写的也就是这个裸名。
                    name.to_string()
                } else if want == *only {
                    format!("{only}::{short}")
                } else {
                    name.to_string()
                }
            },
            // 空集合 (本 TU 内该短名没有任何声明侧记录) 与 size>1 (跨命名空间歧义)
            // 都不猜: 原样返回, 与 D268 之前逐字一致。
            _ => {
                // D612 第二半: 前缀也可能在**声明侧**就丢了 —— 限定头的特化
                // (`template <> struct ns::tr<ns::X> {…}`, D204 的落地形态) 把主模板名
                // 登记成末段裸名 `tr`; 本站把使用点从裸名改成书写形态的 `ns::tr` 之后,
                // 两侧再也对不上 (实测回归: `undeclared tpl static access: f`)。
                // 归一仍只许在这一座里补, 且两条同时成立才退到末段键:
                //   ① 书写的那一段前缀**确实在**这枚短名的声明前缀集合里 (`ns` 由同名
                //      的前置声明记着) —— 拼错的限定名 (`b::tr`) 仍然不猜, 比 D612 之前
                //      「语法层把整段前缀抹掉、于是什么都猜得到」还多拒一形;
                //   ② 表里存在**不带前缀**的这条登记 (少了这一条就是真歧义, 不动)。
                if name == short {
                    return name.to_string();
                }
                let want = name
                    .strip_suffix(short)
                    .unwrap_or("")
                    .trim_end_matches("::");
                if !want.is_empty() && prefixes.contains(&want) && self.has_bare_declaration(short)
                {
                    return short.to_string();
                }
                name.to_string()
            },
        }
    }

    /// 未限定模板名的**词法作用域**归一: 从 `ns` 起由内向外试 `ns::name`.
    ///
    /// [`Self::canonical_name`] 只能在「全 TU 的声明前缀唯一」时归一裸名; 一旦两个
    /// 命名空间各有一枚同名模板 (`cxx11::a::check` / `cxx11::b::check`), 它按 D268
    /// 的「歧义不猜」原样返回裸名. 但 C++ 的未限定查找是**有作用域**的: 写在
    /// `namespace b` 里的 `check<void>` 必须解析到 `cxx11::b::check`.
    ///
    /// 缺这一层时, 同一枚 typedef 会算出 `__dcc_template_check_void` —— 一个两边
    /// 都不认的名字. 实测 GCC `configure` 的 C++14 探针: `cxx11::test_static_assert
    /// ::check` 与 `cxx11::test_double_right_angle_brackets::check` 并存, 后者里的
    /// `typedef check<void> …` 触发 `unknown class type`.
    ///
    /// 命中面只认**精确登记名** (有体主模板 / 偏特化 / 全特化). 由内向外一路不命中
    /// 时退回 [`Self::canonical_name`] —— 全局模板与「声明前缀唯一」两种既有行为
    /// 逐字不变. 已带 `::` 的书写形态仍走 D1105 的相对限定名解析.
    pub fn canonical_name_in_scope(&self, name: &str, ns: Option<&str>) -> String {
        if name.contains("::") {
            return match self.qualify_relative_name(name, ns) {
                Some(q) => self.canonical_name(&q),
                None => self.canonical_name(name),
            };
        }
        let mut scope = ns;
        while let Some(s) = scope {
            let q = format!("{s}::{name}");
            let declared = self.has_template_exact(&q)
                || self.partials.iter().any(|p| p.name == q)
                || self.full_specs.iter().any(|f| f.name == q);
            if declared {
                return q;
            }
            scope = s.rfind("::").map(|i| &s[..i]);
        }
        self.canonical_name(name)
    }

    /// D612: 声明侧是否存在**不带前缀**的这条登记 (三张有体的表;
    /// `fwd_class_templates` 本来就按短名索引, 不参与这一问)。
    ///
    /// 存在的理由: 限定头的特化 (D204) 与前置声明 (D101/D268) 记录的作用域形态**不同**——
    /// 前者只剩末段裸名, 后者另存一份前缀串。`canonical_name` 要分辨「书写名对不上是
    /// 因为登记侧丢了段」还是「因为这根本是两枚实体」, 只能两张都问。
    fn has_bare_declaration(&self, short: &str) -> bool {
        self.has_template_exact(short)
            || self.partials.iter().any(|p| p.name == short)
            || self.full_specs.iter().any(|f| f.name == short)
    }

    /// D268: 短名 `short` 在本 TU 内的**声明侧命名空间前缀集合** (`""` = 全局)。
    ///
    /// 只做「收集 + 去重」, 不含任何选择判断 —— 判据留在 [`Self::canonical_name`]
    /// 一处, 免得两条通道各持半套规则 (D268 的教训正是规则散落在书写形态上)。
    /// 顺序稳定性: 按 `templates → partials → full_specs → fwd_class_templates`
    /// 首次出现的顺序去重, 使同一输入永远得到同一集合 (归一是单调函数, 实例名与
    /// 缓存 key 都依赖它, 不能随迭代顺序漂移)。
    fn declared_prefixes_of(&self, short: &str) -> Vec<&str> {
        // 1. 先收齐**声明侧**的登记名 (三张表里的模板名), 再统一取前缀 —— 前缀取法
        //    只有一处 (`::` 左侧, 裸名记 `""` = 全局), 不会三张表各有一套口径。
        let mut names: Vec<&str> = Vec::new();
        if let Some(indices) = self.template_short_name_indices.get(short) {
            for &i in indices {
                names.push(&self.templates[i].name);
            }
        }
        for p in &self.partials {
            if short_name(&p.name) == short {
                names.push(&p.name);
            }
        }
        for f in &self.full_specs {
            if short_name(&f.name) == short {
                names.push(&f.name);
            }
        }
        let mut out: Vec<&str> = Vec::new();
        for n in names {
            let pre = match n.rfind("::") {
                Some(pos) => &n[..pos],
                None => "",
            };
            if !out.contains(&pre) {
                out.push(pre);
            }
        }
        // 2. 只有前置声明的主模板 (`fwd_class_templates`, D101) 从不进上面三张表,
        //    它的命名空间链单独记在 `prefixes` 里 —— D268 的实测缺口正在这:
        //    `gcc/wide-int.h:427` 的 `template <typename T> struct int_traits;`。
        if let Some(fwd) = self.fwd_class_templates.get(short) {
            for p in &fwd.prefixes {
                let ps: &str = p.as_str();
                if !out.contains(&ps) {
                    out.push(ps);
                }
            }
        }
        out
    }

    /// D268: `(声明身份, 折叠后实参)` → **实例类名**, 与缓存里有没有这条实例无关。
    ///
    /// 存在的理由: 实例名此前有两条独立算路 —— 命中缓存时取
    /// [`Self::instance_class_name`] (经注册表规范名), 没命中时调用方就地用
    /// `instantiated_class_name(使用点书写的名字, 实参)` 现算。后者**不经规范名**,
    /// 于是同一特化在基类子句里 (`int_traits<char>`) 与在引用点里
    /// (`wi::int_traits<char>`) 会算出两个名字, 「同源」只剩巧合。本函数把这条
    /// 兜底也收进注册表这一条真源: 规范名 + [`Self::fold_args`] 之后才拼实例名,
    /// 与 `instantiate_class` 落地实例名用的完全是同一条命名规则。
    ///
    /// 不覆盖: 默认实参补齐 (那是 `instance_class_name` 命中缓存那一侧的事; 这里
    /// 只在**缓存里没有**该实例时被调用, 补齐与否都不改变「两条通道同名」这一目的)。
    pub fn declared_instance_name(&self, name: &str, args: &[MangleType]) -> String {
        let canon = self.canonical_name(name);
        let folded = self.fold_args(args);
        instantiated_class_name(&canon, &folded)
    }

    /// 第 18 轮（续 12）[temp.type]/1: 把**合成实例类名**还原成它所指的
    /// class-template-id。
    ///
    /// `native` 的 `index_class(Some(reg))` 会把实例类体里每一处类模板拼写折成
    /// 实例名 (`replace_template_type`: `poly_int<1,long>` →
    /// `Class("__dcc_template_poly_int_n1_long")`), `TplEnv` 里记下的成员/返回类型
    /// 因此是**实例名**。而函数模板推导的模式一侧 (`td.decl` 的形参表) 永远停在
    /// 书写形 `Template{poly_int,[N,C]}` —— 两边一个是类、一个是 template-id,
    /// `collect_bindings_at` 没有可用的臂, 一个绑定也收不到。
    ///
    /// 实测: `maybe_ne (TYPE_VECTOR_SUBPARTS (…), TYPE_VECTOR_SUBPARTS (…))`
    /// (`c-family/c-common.cc:1107`) 的两个实参都是 `poly_int<1,long>` 的实例名,
    /// 四枚 `maybe_ne` 候选全体「推不出」⇒
    /// `no matching function for call to 'maybe_ne(poly_int<1,long>, poly_int<1,long>)'`
    /// (c-common.cc 的首错)。还原后 `N`/`C` 正常绑定, 实例与书写形那一侧同键
    /// ([temp.type]/1: 别名/单态化换了写法, 类型没换)。
    ///
    /// 只认**身份账里对得上号**的名字 (生成它的那一次实例化就是唯一真源, 见
    /// [`Self::instance_identity`]), 且必须能被 [`Self::declared_instance_name`]
    /// 逐字复现 —— 任何对不上号的名字原样保留, 绝不按前缀猜属主或实参。
    pub fn unfold_instance_type(&self, ty: &MangleType) -> MangleType {
        match ty {
            MangleType::Class(n) => match self.instance_identity.get(n) {
                Some((primary, args)) if self.declared_instance_name(primary, args) == *n => {
                    MangleType::Template {
                        name: primary.clone(),
                        args: args.clone(),
                    }
                },
                _ => ty.clone(),
            },
            // 推导的入口类型常是 `const poly_int<…> &` —— 实例名可能嵌在引用 /
            // 指针 / cv / 数组里, 逐层同构地还原。
            MangleType::Pointer { to_cv, to } => {
                MangleType::ptr_cv(*to_cv, Box::new(self.unfold_instance_type(to)))
            },
            MangleType::Reference { to_cv, to } => {
                MangleType::lref_cv(*to_cv, Box::new(self.unfold_instance_type(to)))
            },
            MangleType::RvalueReference { to_cv, to } => {
                MangleType::rref_cv(*to_cv, Box::new(self.unfold_instance_type(to)))
            },
            MangleType::Qualified { cv, to } => {
                MangleType::qualified(*cv, Box::new(self.unfold_instance_type(to)))
            },
            MangleType::Array(t, n) => {
                MangleType::Array(Box::new(self.unfold_instance_type(t)), *n)
            },
            MangleType::ArrayDyn(t, sz) => {
                MangleType::ArrayDyn(Box::new(self.unfold_instance_type(t)), sz.clone())
            },
            MangleType::Function { ret, params } => MangleType::Function {
                ret: Box::new(self.unfold_instance_type(ret)),
                params: params
                    .iter()
                    .map(|p| self.unfold_instance_type(p))
                    .collect(),
            },
            MangleType::VariadicPack(p) => {
                MangleType::VariadicPack(p.iter().map(|t| self.unfold_instance_type(t)).collect())
            },
            other => other.clone(),
        }
    }

    /// 注册偏特化
    pub fn register_partial(
        &mut self,
        name: String,
        params: &[String],
        pattern_text: String,
        decl: &CppDecl,
    ) {
        // D204: 偏特化形参名同样是依赖名。
        self.note_formal_names(params.iter().cloned());
        // D204: 偏特化的形参同样是依赖名 (`template<class T> struct A<T*> {}` 的 `T`)。
        self.note_formal_names(params.iter().cloned());
        // D198: 先把模式文本结构化 (`generic_wide_int < storage >` →
        // `Spec{primary:"generic_wide_int", args:[Formal("storage")]}`);
        // 解析不出的语法保持 `None`, 匹配退回旧的文本比对.
        // D208: 每一段先过 D204 的**书写态归一** (`normalize_written_arg_text`)。
        // 这一步是必需而不是修饰: `pattern_text` 是 parser 的 **token 拼接**产物,
        // 于是 `pct<T, wi::VAR>` 到这里的第二段是 `wi :: VAR`, 含空白的它既过不了
        // `is_pattern_ident_chars` (标识符里不可能有空白), 也进不了
        // `builtin_pattern_key` —— 整条模式因此退成 `patterns = None`, 只能走旧的
        // 文本比对; 而旧通道拿 `wi :: VAR` 去比实参键 (`n1` / `wi_VAR`), 永不成立,
        // 于是**偏特化静默不选、取值退回主模板** (实测 t28c: g++ 7, dcc 1)。
        let patterns = split_pattern_args(&pattern_text)
            .iter()
            .map(|p| parse_pattern_arg(&normalize_written_arg_text(p), params))
            .collect::<Option<Vec<_>>>();
        // 声明作用域 = 模板限定名去掉最后一段 (`wi::binary_traits` -> `wi`)。
        let scope_prefix = name
            .rsplit_once("::")
            .map(|(prefix, _)| prefix.to_string())
            .unwrap_or_default();
        self.partials.push(PartialSpecEntry {
            name,
            param_names: params.to_vec(),
            patterns,
            scope_prefix,
            pattern_text,
            decl: decl.clone(),
        });
    }

    /// 注册全特化
    pub fn register_full(
        &mut self,
        name: String,
        specific_args: Vec<MangleType>,
        class: &crate::cpp::parser::ClassDecl,
    ) {
        self.full_specs.push(FullSpecEntry {
            name,
            specific_args,
            class: class.clone(),
        });
    }

    /// 查找模板 (按名)
    pub fn find(&self, name: &str) -> Option<&TemplateDecl> {
        let canon = self.canonical_name(name);
        self.template_indices(&canon)
            .first()
            .map(|&i| &self.templates[i])
    }

    /// `name<args>` **已实例化**后的类名; 未实例化则 None.
    ///
    /// 显式实参可以省略带默认值的尾部形参
    /// (`template <class K, class V, class C = int>` 用 `fm<int, int>`),
    /// 而实例缓存与实例类名都以 `resolve_args` 补全后的实参为准. 直接拿调用点
    /// 实参算 `instantiated_class_name` 会得到少一段的
    /// `__dcc_template_fm_int_int`, 与真正登记的 `__dcc_template_fm_int_int_int`
    /// 不是同一个符号 —— 类型替换静默不发生, 最后在 sema 变成
    /// `unknown class type`. 本函数以**缓存里的实例声明名**为唯一真值.
    pub fn instance_class_name(&self, name: &str, args: &[MangleType]) -> Option<String> {
        // [temp.arg.nontype]: 与实例化同源的前提是先折叠依赖常量子式
        let name = self.canonical_name(name);
        let args = self.fold_args(args);
        let mut keys = vec![Self::key_for(&name, &args)];
        // D208: 这里的「补齐省略的默认实参」必须走 `default_at`/`fill_template_id`
        // 这**同一条**通道 (与 `instantiate_class` / `pick_partial` / 实例命名同源),
        // 不能只靠 `resolve_args` —— 后者只在主模板已 `register` 时才认得形参表。
        // 主模板只有前置声明时 (`gcc/poly-int.h:65` 的 `poly_coeff_traits`, 偏特化
        // 才是唯一体) `find` 为空, 于是使用点 `A<int>` 的键永远少一段, 查不到
        // 真正登记的 `__dcc_template_A_int_<默认>`: 直接访问变成
        // `undeclared tpl static access`, 嵌套在别的模板成员初值里时更坏 —— 上游
        // 拿不到常量就把那条初值**丢掉**, 最终发射成「读一个没写过的栈槽」
        // (实测退出码 8/56/136/248, 全是 8 的倍数 = 栈上残留的指针)。
        let filled = self.fill_default_args_for_matching(&name, &args);
        if filled != args {
            let fk = Self::key_for(&name, &filled);
            if !keys.contains(&fk) {
                keys.push(fk);
            }
        }
        if let Some(td) = self.find(&name) {
            if let Some(resolved) = self.resolve_args(td, &args) {
                let rk = Self::key_for(&name, &resolved);
                if !keys.contains(&rk) {
                    keys.push(rk);
                }
            }
        }
        for k in keys {
            if let Some(CppDecl::Class(c)) = self.inst_cache.get(&k) {
                return Some(c.name.clone());
            }
        }
        None
    }

    /// D(is-a) [temp.expl.spec]/1: 登记一条**成员函数模板显式特化**的形参表。
    ///
    /// `class` 是类外定义里书写的所属类 (`H<const insn *>`), `member` 是成员名,
    /// `params` 是那枚特化的函数形参表。实参文本走 [`Self::written_spec_args`]
    /// 这**同一条**编码器 —— 与 `instance_class_name` / 使用点归一化同一份口径,
    /// 否则使用点写的 `const insn *` 与声明侧编出两个键, 特化永远命中不了。
    pub fn register_member_expl_spec(
        &mut self,
        class: &str,
        member: &str,
        params: &[(String, MangleType)],
    ) {
        let Some(seg) = split_qualified_depth0(class).last().copied() else {
            return;
        };
        let (base, Some(args_text)) = split_template_id_segment(seg) else {
            return;
        };
        let canon = self.canonical_name(base);
        let Some(args) = self.written_spec_args(&canon, args_text) else {
            return;
        };
        let key = (canon.clone(), Self::key_for(&canon, &args), member.to_string());
        let sig: Vec<MangleType> = params.iter().map(|(_, t)| t.clone()).collect();
        let slot = self.member_template_expl_specs.entry(key).or_default();
        if !slot.contains(&sig) {
            slot.push(sig);
        }
    }

    /// D(is-a): 这一格调用是否命中了**成员函数模板的显式特化** (签名逐位接得住)。
    ///
    /// 命中 ⇒ 调用点必须原样交 sema 的类作用域决议 (那枚特化是普通成员函数),
    /// **不许**走单态化通道 —— 否则类内的泛型成员模板会被实例化出来顶替它
    /// (见 [`Self::member_template_expl_specs`] 的根因)。
    pub fn member_explicit_spec_accepts(
        &self,
        tmpl: &str,
        args: &[MangleType],
        member: &str,
        arg_tys: &[MangleType],
    ) -> bool {
        let canon = self.canonical_name(tmpl);
        let norm = self.normalize_template_id(&canon, args);
        let key = (canon.clone(), Self::key_for(&canon, &norm), member.to_string());
        let Some(sigs) = self.member_template_expl_specs.get(&key) else {
            return false;
        };
        sigs.iter().any(|sig| {
            if sig.len() != arg_tys.len() {
                return false;
            }
            sig.iter().zip(arg_tys).all(|(p, a)| {
                let p = self.fold_arg(p, 0);
                // 调用实参带的是**左值引用层** (推导口径); 形参不是引用时按
                // [temp.deduct.call]/1 剥掉那一层再比 (同一口径见 `collect_bindings`)。
                let a0 = if matches!(
                    p,
                    MangleType::Reference { .. } | MangleType::RvalueReference { .. }
                ) {
                    a.clone()
                } else {
                    match a {
                        MangleType::Reference { to, .. }
                        | MangleType::RvalueReference { to, .. } => (**to).clone(),
                        other => other.clone(),
                    }
                };
                let a = self.fold_arg(&a0, 0);
                match (&p, &a) {
                    // [conv.qual]/4: 特化形参可以比实参**更**限定 (加 const), 反向不行。
                    // 实参侧的被指 cv 可能在推断里已经丢了一次 (`&const_obj` 的
                    // `infer_expr_ty` 只给裸类型), 因此这里按「形参 cv ⊇ 实参 cv」判,
                    // 不按逐字相等判 —— 逐字相等会把合法调用漏给泛型体。
                    (
                        MangleType::Pointer { to_cv: pcv, to: pt },
                        MangleType::Pointer { to_cv: acv, to: at },
                    ) => pcv.covers(*acv) && type_key(pt) == type_key(at),
                    _ => type_key(&p) == type_key(&a) || call_arg_compatible(&p, &a),
                }
            })
        })
    }

    /// 按名取**全部**候选模板 (重载集) 及其在主表中的下标;
    /// 下标是同一 name+args 不同候选的区分符 (见 `fn_inst_key`).
    ///
    /// 名字先过 [`Self::canonical_name`]: 限定名与短名两种书写必须看到同一个候选集。
    pub fn candidates_named(&self, name: &str) -> Vec<(usize, &TemplateDecl)> {
        let canon = self.canonical_name(name);
        self.templates_named(&canon)
    }

    /// **调用位置**的候选集: 只含**函数模板**。
    ///
    /// [over.match.functions]/1 里进入重载决议的是函数候选集; 类模板名写在调用位
    /// (`Box<int>(3, 4)`, 即 [expr.type.conv]/2 的函数式临时量构造) 根本不是函数调用,
    /// 它归 sema 的构造路径管。这一条过滤是**必须**的, 不只是清理: 不过滤时
    /// `normalize_args` 会把那个类模板候选当成可行候选返回 (元数校验对 Class 体
    /// 同样通过), native 随即把被调名改写成 `__dcc_tplfn_Box_0_int` —— 一个定义侧
    /// 永不发出的符号, 于是合法代码报 `undeclared identifier`。而
    /// [`Self::only_fn_templates_named`] 早已认识「类模板名在调用位不是函数调用」,
    /// 只在报错门控上用; 候选集这一侧的同一事实由本函数一处承载。
    pub fn call_candidates_named(&self, name: &str) -> Vec<(usize, &TemplateDecl)> {
        let canon = self.canonical_name(name);
        self.call_candidates_named_exact(&canon)
    }

    fn call_candidates_named_exact(&self, name: &str) -> Vec<(usize, &TemplateDecl)> {
        let mut candidates: Vec<(usize, &TemplateDecl)> = self
            .templates_named(name)
            .into_iter()
            .filter(|(_, td)| {
                matches!(
                    td.decl,
                    CppDecl::FreeFn { .. }
                        | CppDecl::MemberFn { .. }
                        | CppDecl::OperatorFn { class: None, .. }
                )
            })
            .collect();
        candidates.sort_by_key(|(_, td)| td.explicit_spec_args.is_none());
        candidates
    }

    /// M51: 是否存在某个函数/类模板注册表项可作为隐式推导候选
    /// D413 [temp.decls]/1.2 + [over.match.ctor]: **构造函数模板**的候选集 ——
    /// 与 [`Self::call_candidates_named`] 严格分开的另一条轴。
    ///
    /// 分开承载的理由不是整洁：函数调用那条候选集一旦收进 `CppDecl::Ctor`，
    /// `Box<int>(3)` 这类「类模板名写在调用位」的形状就可能被一枚构造模板候选抢走
    /// （那里正是 `call_candidates_named` 注释里记过的坑）。构造这条轴上的候选身份是
    /// 「所属类 + 形参表」，注册名固定 `{class}::ctor`。
    pub fn ctor_candidates_of(&self, class_name: &str) -> Vec<(usize, &TemplateDecl)> {
        let name = self.canonical_name(&format!("{class_name}::ctor"));
        self.templates_named(&name)
            .into_iter()
            .filter(|(_, t)| matches!(t.decl, CppDecl::Ctor { .. }))
            .collect()
    }

    /// D413: 对 `class_name` 的全部构造函数模板候选逐条做隐式实参推导，返回首个成功的
    /// `(候选下标, 实参表)`。SFINAE 口径与 [`Self::deduce_for_call`] 同一条：推导失败 /
    /// `requires` 不满足 / 签名里的依赖名代入后不存在 ⇒ 静默跳过，全部失败才 `None`。
    /// [over.match.best]/2: 转换序列等同时, **非模板函数**优于函数模板的特化。
    ///
    /// `apply_ctor_demand` 只负责物化构造模板。宿主类体里若已有一枚非模板构造的
    /// 形参与本次实参逐位精确相等, 这一格归 sema 的常规重载决议, 不该由本路径
    /// 代出一枚模板特化 —— 否则会凭空实例化 GCC 根本不会生成的模板体: 实测
    /// `gcc/wide-int.h:1067` 的 `wide_int_ref_storage (const wi::storage_ref &)`
    /// 被当成 `:1085` 的 `template<typename T> wide_int_ref_storage (const T &x)`,
    /// 后者体里的 `wi::get_precision (x)` 于是生成
    /// `__dcc_tplfn_wi_get_precision_162_wi_storage_ref`, 再去问并不存在的
    /// `int_traits<wi::storage_ref>::get_precision`。
    ///
    /// 只查**模板注册表里那一份主模板/偏特化声明** (`inst_cache` 对这类宿主是空的,
    /// 与 `ctor_candidates_of` 同源), 只认逐位精确相等 (允许实参是形参剥掉顶层
    /// 引用后的同一类型), 不按裸名全表找同名构造, 也不放宽到「可转换」——
    /// 放宽会把合法的用户定义转换构造一起吞掉 (D612/D268/D613)。
    pub fn non_template_ctor_exactly_matches(
        &self,
        class_name: &str,
        arg_tys: &[MangleType],
    ) -> bool {
        // 宿主是实例名, 类体在模板注册表里按**主模板名**登记 (`t.name`)。
        // 还原路径两条: ① `instance_identity` (实例身份账, 精确);
        // ② `instantiated_class_name` 的拼名规则 (`__dcc_template_{flat}_…`) 反查
        // —— 有些宿主只从构造候选链派生, 身份账里没有它。两条都只做「名字还原」,
        // 不按裸名猜属主: 还原出来的仍是**这一枚宿主**自己的主模板。
        let primaries: Vec<String> = match self.instance_identity.get(class_name) {
            Some((primary, _)) => vec![primary.clone()],
            None if !class_name.starts_with(INSTANCE_NAME_PREFIX) => Vec::new(),
            None => self
                .templates
                .iter()
                .filter_map(|t| {
                    let mut d: &CppDecl = &t.decl;
                    while let CppDecl::Template { decl, .. } = d {
                        d = decl;
                    }
                    if !matches!(d, CppDecl::Class(_)) {
                        return None;
                    }
                    let flat = format!("{}{}", INSTANCE_NAME_PREFIX, t.name.replace("::", "_"));
                    // 实例名 = 前缀 + `_` + 实参键; 必须正好落在分隔符上, 否则
                    // `A_b` 会被 `A` 的前缀吞掉。
                    class_name
                        .strip_prefix(&flat)
                        .and_then(|r| r.strip_prefix('_'))
                        .map(|_| t.name.clone())
                })
                .collect(),
        };
        primaries.iter().any(|primary| {
            let canon = self.canonical_name(primary);
            self.template_indices(&canon).iter().any(|&i| {
                let t = &self.templates[i];
                let mut d: &CppDecl = &t.decl;
                while let CppDecl::Template { decl, .. } = d {
                    d = decl;
                }
                let CppDecl::Class(c) = d else {
                    return false;
                };
                c.members.iter().any(|m| {
                    // 带 `template<…>` 头的构造是构造模板, 归上面的候选链; 这里只认
                    // 类体里直接写死的非模板构造。
                    let CppDecl::Ctor { params, body, .. } = m else {
                        return false;
                    };
                    if params.len() != arg_tys.len() {
                        return false;
                    }
                    let exact = params.iter().zip(arg_tys).all(|((_, p), a)| {
                        if p == a {
                            return true;
                        }
                        matches!(p, MangleType::Reference { to, .. } if to.as_ref() == a)
                    });
                    if !exact {
                        return false;
                    }
                    if body.is_decl {
                        // D(xgcc SIGSEGV): 纯声明不能当「已满足」—— 否则跳过物化、实例永不
                        // 产出 ⇒ 运行期 call 0。唯一例外精确限定到 wide_int_ref_storage 的
                        // (const wi::storage_ref&)：其非模板声明被同形成员模板构造定义顶掉后
                        // 由 parser 形态约束保住，真实 C++ 选非模板，不能物化模板构造生成
                        // GCC 从不实例化的 int_traits<storage_ref>::get_precision。
                        return canon == "wide_int_ref_storage"
                            && c.members.iter().any(|sib| {
                                matches!(sib, CppDecl::Template { decl, .. }
                                    if matches!(&**decl, CppDecl::Ctor { .. }))
                            });
                    }
                    true
                })
            })
        })
    }

    pub fn deduce_for_ctor(
        &self,
        class_name: &str,
        call_arg_tys: &[MangleType],
    ) -> Option<(usize, Vec<MangleType>)> {
        let cands = self.ctor_candidates_of(class_name);
        // D495: 这一问只在**同类的构造模板不止一枚**时开火。单枚候选时它改变不了任何
        // 选择（今天可编的 TU 逐字保持原样），而它要消灭的是「两枚只差 tag 的候选按
        // 注册顺序取第一枚」—— 见 [`Self::ctor_concrete_params_accept`]。
        let ask_params = cands.len() >= 2;
        // D480: 可行**之后**还要问「谁更特殊」。[over.match.best]/2 把「形参表里用
        // 具体形参接住的实参位更多」的那一枚排在 catch-all 之前，而这一问在构造模板上
        // 不是排序的锦上添花，是**终止性**：`gcc/poly-int.h:455` 那一族
        // ```
        // poly_int (const Cs &... cs) : poly_int (tag (), cs...)       // catch-all
        // poly_int (poly_int_full, const Cs &... cs) { …体不再委托… }  // 具体 tag
        // ```
        // 需求 `[poly_int_full, int]` 对两枚都推导成功（catch-all 的包能吞下任何东西），
        // 取注册顺序的第一枚时每次都是 catch-all ⇒ 它的体**又把 tag 加回去**，
        // 于是每轮实参表多一枚、`Cs` 永远在长（实测一枚宿主 `poly_int_n1_ushort` 独占
        // **1152** 条 `ctorinst`、实参表长到 7600+，不动点不收敛）。选中具体 tag 那一枚
        // 之后链才有**基例**（g++ 同理：`sizeof... (Cs) >= N` 折成 `full` 后不再委托）。
        // 两档各管一件事: `None` (根本没有转换路径) 由**筛子**消费 (候选请出),
        // `User` (要一次用户定义转换) 由**排序**消费 (可行但让位)。合并成「都拒」就是把
        // g++ 合法的形换成硬错 (`D497` 那格), 合并成「都放行」就是语料那一族的 catch-all
        // 抢走具体 tag (`D480` 那格: 委托链每轮把 tag 加回实参表, 不动点没有基例)。
        // 同分取**注册顺序**的第一枚 (比较符只许 `<=`) —— 与 `select_converting_ctor` 同一
        // 保守口径, 不许静默改选。
        let mut best: Option<(u32, usize, usize, Vec<MangleType>)> = None;
        for (i, td) in cands {
            let r = match self.deduce_args(td, call_arg_tys) {
                Some(r) => r,
                None => continue,
            };
            if !self.signature_is_viable(td, &r) {
                continue;
            }
            let Some((user, prefix)) = self.ctor_concrete_serves(td, call_arg_tys, ask_params)
            else {
                if std::env::var("DCC_TPL_DEBUG").is_ok() {
                    eprintln!("[tpl] ctortagrej host={class_name} idx={i} args={call_arg_tys:?}");
                }
                continue;
            };
            match best {
                // 先比「要几次用户定义转换」(少者优)，再比「具体形参接住的位数」(多者优)，
                // 两项都同 → 保持**注册顺序**的第一枚 (不许静默改选)。
                Some((b_user, b_prefix, _, _)) => {
                    if user < b_user || (user == b_user && prefix > b_prefix) {
                        best = Some((user, prefix, i, r));
                    }
                },
                None => best = Some((user, prefix, i, r)),
            }
        }
        if std::env::var("DCC_TPL_DEBUG").is_ok() {
            if let Some((user, prefix, i, _)) = &best {
                // 候选枚数由 `ctorapply` 那一行给（native 侧），这里只报**选中的那一枚**与它的分。
                eprintln!("[tpl] ctorpick host={class_name} idx={i} user={user} prefix={prefix}");
            }
        }
        best.map(|(_, _, i, r)| (i, r))
    }

    /// D495/D480: 一枚候选的形参表**逐位问一句**「具体形参怎么接这一枚实参」，交回
    /// `(需要用户定义转换的位数, 用具体形参接住的实参位数)`；判为不可行时交回 `None`。
    ///
    /// 为什么必须有这一问（`D495` 的根）：[`Self::deduce_args`] 只从**含自身模板形参**的
    /// 书写取绑定，所以一枚写成具体类的形参（tag 那一形：
    /// `poly_int (poly_int_full, const C0 &, const Cs &…)`）对推导既不可见、也从未与实参
    /// 比较过。于是同类里两枚只差 tag 的构造模板对同一份实参表**都**「推导成功」，
    /// 取第一枚 ⇒ 物化的是错的那一枚，而**对的那一枚从来不进** sema 的候选表（实测
    /// `ctorinst C::ctor args=[Int] idx=0` 每个宿主只发一次，`resolve_ctor_symbol` 的表里
    /// 只剩那唯一一枚）。下游两种读数同一根：tag 实参与选中那枚不符 ⇒ 静默错值
    /// （交换两枚声明顺序，值跟着翻，`g++ 5` / `dcc 4`）；实参枚数与包形参对不齐 ⇒
    /// 选中的错候选把 `int` 往 `full` 上转 ⇒ 硬拒。
    ///
    /// 为什么同一问还要交回**排序**用数（`D480` 的根）：catch-all
    /// `template<typename... Cs> C (const Cs &...)` 的包能接住任何东西，它对 `[tag, int]`
    /// 也「推导成功」，而 `gcc/poly-int.h:455` 的变参 ctor 体又叫 `: poly_int (tag (), cs...)`
    /// —— 选中 catch-all 时每轮把 tag 加回实参表，不动点**没有基例**（实测一枚宿主独占
    /// 1152 条 `ctorinst`、实参表长到 7600+）。具体 tag 那一枚接住 `tag` 之后体不再委托，
    /// 链才终止。这与 [over.match.best]/2 的「更特殊者优先」是同一件事。
    ///
    /// 只问**书写位有实参**的那几枚（缺失的尾部由默认实参那一圈管，`deduce_args` 的元数
    /// 闸口已判），并在**第一枚包形参**处停下 —— 包的对齐不由这里猜。`ask` = 候选集里还有
    /// 别的候选可问（单候选一律不开火，见 `D497`）。
    fn ctor_concrete_serves(
        &self,
        td: &TemplateDecl,
        call_arg_tys: &[MangleType],
        ask: bool,
    ) -> Option<(u32, usize)> {
        let CppDecl::Ctor { params, .. } = &td.decl else {
            return Some((0, 0));
        };
        let mut user = 0u32;
        let mut prefix = 0usize;
        for (i, (_, p)) in params.iter().enumerate() {
            if i >= call_arg_tys.len() || matches!(p, MangleType::VariadicPack(_)) {
                break;
            }
            // 依赖形参归推导问：这里再问一遍就是第二份算路。
            if type_mentions_name(p, &td.param_names) {
                continue;
            }
            prefix += 1;
            match self.concrete_param_serves(p, &call_arg_tys[i]) {
                ConcreteServe::Identity => {},
                ConcreteServe::User => user += 1,
                // 单候选时这一挡不许开火 (`D497` 那格留的就是它)：没有别的候选可问，
                // 拒掉就是把「今天能编」升级成硬错，而排序在这一格没有意义。
                ConcreteServe::None if ask => return None,
                ConcreteServe::None => user += 1,
            }
        }
        Some((user, prefix))
    }

    /// D480/D495: 这一枚**具体**形参 (不含自身模板形参) 接这一枚实参走哪条路
    /// ([over.ics.rank]/3.2: identity 与标准转换排在用户定义转换之前)。
    ///
    /// `Identity` = 同一个类型，或形参那枚是实参那枚的**传递基类**（派生→基类是标准转换，
    /// 切片进基类那一枚仍排在前）。`User` = 形参是类而实参**折不出类身份**（标量、指针，
    /// 或查不到登记的类名）—— 那条路必须经转换构造函数 / 转型函数，排在标准转换之后，
    /// 但**仍然可行**。`None` = 两侧都折得开 [`Self::class_identity`]、规范化名不同、又不是
    /// 基类关系 —— 这一挡没有任何转换。
    ///
    /// 非类形参一律 `Identity`：整型族的宽窄是 sema `rank_param_arg` 那一圈的轴，本站不判，
    /// 判了就等于给「什么算可行」添第二份口径（`D495` 落地时给它立的规矩）。
    fn concrete_param_serves(&self, param: &MangleType, arg: &MangleType) -> ConcreteServe {
        if param == arg {
            return ConcreteServe::Identity;
        }
        let peeled = match param {
            MangleType::Reference { to, .. } | MangleType::RvalueReference { to, .. } => {
                (**to).clone()
            },
            other => other.clone(),
        };
        if !matches!(peeled, MangleType::Class(_) | MangleType::Template { .. }) {
            return ConcreteServe::Identity;
        }
        let (Some(p), Some(a)) = (self.class_identity(&peeled, 0), self.class_identity(arg, 0))
        else {
            return ConcreteServe::User;
        };
        if p.0 == a.0 || self.derives_from(&a, &p.0, 0) {
            return ConcreteServe::Identity;
        }
        ConcreteServe::None
    }

    /// D495: 「这一枚类型在本 TU 里**叫什么**、它的**直接基类**是哪几枚」。
    ///
    /// 三条既有表按顺序问，不新铸第四张：普通类 (`plain_classes`，键允许带限定名或裸名，
    /// 口径同 [`Self::base_has_member`]) → typedef/using 别名目标 (`type_alias`，同一兜底
    /// 顺序) → 实例与嵌套类体 ([`Self::class_decl_of_type`])。返回的类名取**命中的那张表
    /// 里的键**，于是 `full` 与 `ns::full` 归一到同一个串；实例的书写名 (`Template{name,args}`)
    /// 与它的摊平实例名也归一到同一个 `ClassDecl::name`。
    /// 三处都查不到 ⇒ `None`，调用点按「不可判」放行。
    fn class_identity(&self, ty: &MangleType, depth: u32) -> Option<(String, Vec<String>)> {
        if depth >= MAX_FOLD_DEPTH {
            return None;
        }
        let of_class = |bases: Vec<(String, Vec<MangleType>)>| -> Vec<String> {
            bases.into_iter().map(|(n, _)| n).collect()
        };
        if let MangleType::Class(raw) = ty {
            // D480: `MangleType::Class` 里存的名字**可以带着 elaborated-specifier**（实测需求表
            // 那一形是 `Class("struct tg")`，而候选的形参写的是 `Class("tg")`），三张表的键都是
            // 裸名 ⇒ 身份算不出来 ⇒ `concrete_param_serves` 交回 `User` 而不是 `Identity`，
            // 排名于是按「少一次用户定义转换」把 catch-all 排到具体 tag 之前（委托链每轮把
            // tag 加回实参表，`D480` ④那一格增殖的正是这一条）。剥前缀交回 **M52 那一份真源**
            // [`crate::cpp::sema::elaborated_tag_name`]，不在这里另写第二条判据。
            let n = crate::cpp::sema::elaborated_tag_name(raw).unwrap_or(raw.as_str());
            if let Some((key, info)) = self
                .plain_classes
                .get_key_value(n)
                .or_else(|| self.plain_classes.get_key_value(short_name(n)))
            {
                return Some(((*key).clone(), of_class(info.bases.clone())));
            }
            if let Some(target) = self.type_alias(n) {
                let target = target.clone();
                return self.class_identity(&target, depth + 1);
            }
        }
        let c = self.class_decl_of_type(ty)?;
        Some((c.name.clone(), c.bases.iter().map(|b| b.name.clone()).collect()))
    }

    /// D495: `desc` 的**传递**基类里有 `base` 这一枚吗 —— 派生到基类是标准转换
    /// ([conv.ptr]/[class.mem] 的切片)，交进基类那一枚构造仍然可行，不许当错。
    ///
    /// 逐层问同一份 [`Self::class_identity`]；查不到的那一层**不算数**（既不宣布「是」
    /// 也不宣布「不是」，只是不再往下钻），所以这一问只为收窄 D495 的开火面，不是基类
    /// 可行性的完整实现（那条在 sema 的 [class.derived] 圈，那里有真 ClassId 与访问级）。
    /// 层数由 `MAX_FOLD_DEPTH` 收口（`D321` 那条「无界 = 整机 OOM」的账）。
    fn derives_from(&self, desc: &(String, Vec<String>), base: &str, depth: u32) -> bool {
        if depth >= MAX_FOLD_DEPTH {
            return false;
        }
        desc.1.iter().any(|b| {
            b == base
                || self
                    .class_identity(&MangleType::Class(b.clone()), 0)
                    .is_some_and(|id| self.derives_from(&id, base, depth + 1))
        })
    }

    /// M51: 是否存在某个函数/类模板注册项可作为隐式推导候选
    pub fn has_template_named(&self, name: &str) -> bool {
        let canon = self.canonical_name(name);
        self.has_template_exact(&canon)
    }

    /// D1105 [basic.lookup.qual]/1: 命名空间作用域内写的**相对限定名**, 首段要按
    /// 包围命名空间链由内向外解析成绝对链 —— 查不到就原样保留 (D615 反面: 不许
    /// 编出不存在的绝对名)。
    ///
    /// 这是这条规则的**唯一真源** (D170): 表达式位置 (`fn_call_site`) 与类型位置
    /// (`instantiate_class_ref`) 都调它, 否则同一条相对写法在两处解析出两个身份。
    /// 裸名与绝对限定名都不在这里抢 (前者归 D374, 后者已是绝对)。
    pub fn qualify_relative_name(&self, name: &str, ns: Option<&str>) -> Option<String> {
        if !name.contains("::") || name.starts_with("::") {
            return None;
        }
        let mut scope = ns;
        while let Some(s) = scope {
            let q = format!("{s}::{name}");
            if self.has_template_named(&q) {
                return Some(q);
            }
            scope = s.rfind("::").map(|i| &s[..i]);
        }
        None
    }

    /// D460: 「这一枚成员模板是不是已经在表里」—— 按**指纹**问，不按裸名问。
    ///
    /// 指纹走 [`Self::decl_from`] 那条纯路径，与 [`Self::register_with_prefix`] 真正
    /// 推进表里的那一份同源：候选名自带 `::` 时前缀那一步不动它（构造模板的候选名是
    /// `{class}::ctor`，已带限定），而 `apply_fwd_defaults` / `absorb_redecl_fn_defaults`
    /// 只归一 `defaults`，**不进** [`TemplateDecl::fingerprint`]。
    /// 因此这里算出的串与那里登记用的串逐字相同，判据不会分叉。
    ///
    /// 为什么不用 `has_template_named`：裸名对构造模板是**同类共享**的（[over.load]
    /// 只看「名字 + 函数类型」），第二条重载会被当成重复丢掉；同名同形的两种书写
    /// （同一实例被重复请求）仍然在这里一次到位，不进 `register_with_prefix`
    /// 那条会 `retain` 删表项、把已发出的候选下标整体错位的退路。
    pub fn has_template_fingerprint_of(
        &self,
        prefix: &str,
        targs: &crate::cpp::parser::TemplateArgs,
        requires: &Option<String>,
        decl: &CppDecl,
    ) -> bool {
        let Some(mut td) = Self::decl_from(targs, requires, decl.clone()) else {
            return false;
        };
        if !td.name.contains("::") {
            td.name = format!("{prefix}::{}", td.name);
        }
        let fp = td.fingerprint();
        self.template_fingerprint_indices.contains_key(&fp)
    }

    /// 该名字是否**只**由函数模板承载 (至少一个函数模板候选, 且无类模板同名).
    ///
    /// 用于"无匹配函数"硬报错的门控: 类模板名出现在调用位置
    /// (`std::vector<int>(other)` 这种临时量构造 / 函数式类型转换) 不是
    /// 函数调用, 按候选决议失败报错会把合法代码拒之门外.
    pub fn only_fn_templates_named(&self, name: &str) -> bool {
        let canon = self.canonical_name(name);
        let mut saw_fn = false;
        for (_, t) in self.templates_named(&canon) {
            match &t.decl {
                CppDecl::FreeFn { .. } => saw_fn = true,
                _ => return false,
            }
        }
        saw_fn
    }

    /// 注册 C++20 概念 `concept C = constraint;`
    /// `params` 是包裹它的 `template <typename T, ...>` 形参名列表.
    pub fn register_concept(&mut self, name: &str, params: &[String], body: &str) {
        self.concepts.insert(name.to_string(), body.to_string());
        self.concept_params
            .insert(name.to_string(), params.to_vec());
    }

    /// 记录模板/概念定义锚点 (取首次出现的顶层位置)
    pub fn set_anchor(&mut self, name: &str, anchor: usize) {
        self.anchors.entry(name.to_string()).or_insert(anchor);
    }

    /// 查询定义锚点 (未登记时返回 usize::MAX, 由调用方按"追加到末尾"处理)
    pub fn anchor_of(&self, name: &str) -> usize {
        // 锚点按**限定名**登记 (见 `collect_templates_from_decl`), 短名使用点
        // 必须先归一, 否则实例会被插到错误的位置 (下游看不到字段类型定义)。
        let canon = self.canonical_name(name);
        self.anchors
            .get(name)
            .copied()
            .or_else(|| self.anchors.get(&canon).copied())
            .unwrap_or(usize::MAX)
    }

    /// D(anchor-cand): **选中的那条候选**自己的锚点 (未登记时 `None`)。
    ///
    /// `anchor_of` 答的是「同名模板的首次出现」, 对「前有声明、后有定义」的函数模板
    /// 那是**声明**的位置; 而实例体按定义点查找名字 ([basic.lookup.unqual]), 必须
    /// 落在**定义**之后。见 [`TemplateDecl::anchor`]。
    pub fn anchor_of_candidate(&self, idx: usize) -> Option<usize> {
        self.templates
            .get(idx)
            .map(|t| t.anchor)
            .filter(|a| *a != usize::MAX)
    }

    /// 展开约束文本中的概念引用 `C<args...>` → `(概念体[形参:=实参])`.
    ///
    /// 与 `feature_degrade::expand_concepts` 的"只认单形参且固定叫 T"不同,
    /// 这里按概念自己的形参名逐个绑定, 因此
    ///   - 多形参概念 (`same_as<T, U>`) 能正确替换两个形参;
    ///   - 概念形参与外层模板形参同名/不同名都不会串味;
    ///   - 概念嵌套引用概念会在下一轮循环里继续展开 (上限 8 层防环).
    pub fn expand_concept_refs(&self, cond: &str) -> String {
        let mut cur = crate::cpp::feature_degrade::normalize_constraint(cond);
        for _ in 0..8 {
            let Some((start, lt, close, name)) = self.find_concept_ref(&cur) else {
                break;
            };
            // 实参区间位于左尖括号与右尖括号之间, 而不是 名字起点+1 .
            // Small<T> 的名字占 5 个字符, 用 start+1 会切出 mall<T 这种垃圾,
            // 概念形参随即被绑成错误文本, 展开出的约束体整个失真.
            let args_txt: Vec<String> = split_template_args(&cur[lt + 1..close])
                .into_iter()
                .map(|s| s.trim().to_string())
                .collect();
            let body = &self.concepts[&name];
            let mut ctx = crate::cpp::feature_degrade::SfinaeCtx::new();
            if let Some(params) = self.concept_params.get(&name) {
                for (p, a) in params.iter().zip(args_txt.iter()) {
                    ctx.bind(p.clone(), a.clone());
                }
            }
            let expanded = crate::cpp::feature_degrade::try_substitute(body, &ctx)
                .unwrap_or_else(|_| body.clone());
            cur.replace_range(start..=close, &format!("({})", expanded));
        }
        crate::cpp::feature_degrade::normalize_constraint(&cur)
    }

    /// 在 (已规范化的) 约束文本里找第一个概念引用:
    /// 返回 (名字起点, 左尖括号位置, 右尖括号位置, 概念名).
    ///
    /// 三个下标语义必须和调用方对齐: 名字区间 [start, lt), 实参区间 (lt, close).
    fn find_concept_ref(&self, text: &str) -> Option<(usize, usize, usize, String)> {
        let bytes = text.as_bytes();
        let is_ident_start = |b: u8| b.is_ascii_alphabetic() || b == b'_';
        let is_ident_cont = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
        let mut i = 0usize;
        while i < bytes.len() {
            if !is_ident_start(bytes[i])
                || (i > 0 && (is_ident_cont(bytes[i - 1]) || bytes[i - 1] == b':'))
            {
                i += 1;
                continue;
            }
            let mut j = i;
            while j < bytes.len() && is_ident_cont(bytes[j]) {
                j += 1;
            }
            // 允许限定名 `std::Foo<...>`
            let mut name_end = j;
            while name_end + 1 < bytes.len() && &bytes[name_end..name_end + 2] == b"::" {
                let mut k = name_end + 2;
                while k < bytes.len() && is_ident_cont(bytes[k]) {
                    k += 1;
                }
                name_end = k;
            }
            if name_end < bytes.len() && bytes[name_end] == b'<' {
                let raw = text.get(i..name_end).unwrap_or("");
                // 依次按全名 / 去限定符短名查概念表 (parser 常把 `std::C` 降为 `C`)
                let key = if self.concepts.contains_key(raw) {
                    Some(raw.to_string())
                } else {
                    let short = raw.rsplit("::").next().unwrap_or(raw).to_string();
                    if self.concepts.contains_key(&short) {
                        Some(short)
                    } else {
                        None
                    }
                };
                if let Some(name) = key {
                    if let Some(close) = find_angle_end(bytes, name_end) {
                        return Some((i, name_end, close, name));
                    }
                }
            }
            i = name_end.max(j);
        }
        None
    }

    /// 求值 `requires` 约束表达式.
    ///
    /// 先展开概念引用 (`Integral<T>` → 概念体), 再交给 trait 求值器;
    /// 返回 Some(false) 表示约束不满足 —— 调用方必须按 SFINAE 静默剔除该
    /// 候选, 而不是当硬错误; None 表示无法判定 (保守放行).
    pub fn evaluate_constraint(&self, cond: &str, ctx: &SfinaeCtx) -> Option<bool> {
        let expanded = self.expand_concept_refs(cond);
        if expanded.trim().is_empty() {
            return None;
        }
        crate::cpp::feature_degrade::evaluate_trait_condition(&expanded, ctx)
    }

    /// 实例化 key: `name<type_key(arg0),...>`
    pub fn key_for(name: &str, args: &[MangleType]) -> String {
        let mut s = format!("{}<", name);
        for (i, a) in args.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push_str(&type_key(a));
        }
        s.push('>');
        s
    }

    pub fn template_args_are_materializable(&self, name: &str, args: &[MangleType]) -> bool {
        self.template_id_args_are_materializable(name, args, 0)
    }

    fn template_id_args_are_materializable(
        &self,
        name: &str,
        args: &[MangleType],
        depth: u32,
    ) -> bool {
        if depth >= MAX_FOLD_DEPTH {
            return self.raw_template_id_args_are_materializable(name, args);
        }
        let Some(td) = self.class_template_for_id(name) else {
            if let Some(params) = self.fwd_class_params_for_id(name) {
                return self.args_match_template_params(params, args, depth);
            }
            return args
                .iter()
                .all(|arg| self.type_is_materializable(arg, depth + 1));
        };
        self.template_decl_args_are_materializable(td, args, depth)
    }

    fn raw_template_id_args_are_materializable(&self, name: &str, args: &[MangleType]) -> bool {
        if let Some(td) = self.class_template_for_id(name) {
            if td.template_params.len() == td.param_names.len() {
                return self.raw_args_match_template_params(&td.template_params, args);
            }
        }
        if let Some(params) = self.fwd_class_params_for_id(name) {
            return self.raw_args_match_template_params(params, args);
        }
        args.iter()
            .all(|arg| self.raw_type_is_materializable(arg, 0))
    }

    fn fwd_class_params_for_id(&self, name: &str) -> Option<&[TemplateParam]> {
        let canon = self.canonical_name(name);
        let fwd = self.fwd_class_templates.get(short_name(&canon))?;
        if !fwd.unambiguous() || (fwd.total != usize::MAX && fwd.params.len() != fwd.total) {
            return None;
        }
        let prefix = canon
            .rsplit_once("::")
            .map(|(prefix, _)| prefix)
            .unwrap_or("");
        (fwd.prefixes.first().map(String::as_str) == Some(prefix)).then_some(fwd.params.as_slice())
    }

    fn class_template_for_id(&self, name: &str) -> Option<&TemplateDecl> {
        let canon = self.canonical_name(name);
        self.template_indices(&canon)
            .iter()
            .map(|&i| &self.templates[i])
            .find(|td| matches!(td.decl, CppDecl::Class(_)))
    }

    pub(crate) fn template_decl_args_are_materializable(
        &self,
        td: &TemplateDecl,
        args: &[MangleType],
        depth: u32,
    ) -> bool {
        if td.template_params.len() != td.param_names.len() {
            return args
                .iter()
                .all(|arg| self.type_is_materializable(arg, depth + 1));
        }
        self.args_match_template_params(&td.template_params, args, depth)
    }

    fn args_match_template_params(
        &self,
        params: &[TemplateParam],
        args: &[MangleType],
        depth: u32,
    ) -> bool {
        if depth >= MAX_FOLD_DEPTH {
            return self.raw_args_match_template_params(params, args);
        }
        let mut ai = 0usize;
        let mut names = Vec::<String>::with_capacity(params.len());
        let mut bound = Vec::<MangleType>::with_capacity(params.len());
        for (i, param) in params.iter().enumerate() {
            if param.is_pack {
                let tail = params.len() - i - 1;
                let end = args.len().saturating_sub(tail);
                if end < ai {
                    return false;
                }
                if end == ai + 1 {
                    if let Some(MangleType::VariadicPack(items)) = args.get(ai) {
                        if !items.iter().all(|arg| {
                            self.arg_matches_template_param(param, arg, params, depth + 1)
                        }) {
                            return false;
                        }
                        names.push(param.name.clone());
                        bound.push(MangleType::VariadicPack(items.clone()));
                        ai = end;
                        continue;
                    }
                }
                if !args[ai..end]
                    .iter()
                    .all(|arg| self.arg_matches_template_param(param, arg, params, depth + 1))
                {
                    return false;
                }
                names.push(param.name.clone());
                bound.push(MangleType::VariadicPack(args[ai..end].to_vec()));
                ai = end;
                continue;
            }
            if let Some(arg) = args.get(ai) {
                if !self.arg_matches_template_param(param, arg, params, depth + 1) {
                    return false;
                }
                names.push(param.name.clone());
                bound.push(arg.clone());
                ai += 1;
                continue;
            }
            let Some(default) = param.default.as_ref() else {
                continue;
            };
            let value = substitute_type(default, &names, &bound);
            if !self.arg_matches_template_param(param, &value, params, depth + 1) {
                return false;
            }
            names.push(param.name.clone());
            bound.push(value);
        }
        true
    }

    fn raw_args_match_template_params(
        &self,
        params: &[TemplateParam],
        args: &[MangleType],
    ) -> bool {
        let mut ai = 0usize;
        let mut names = Vec::<String>::with_capacity(params.len());
        let mut bound = Vec::<MangleType>::with_capacity(params.len());
        for (i, param) in params.iter().enumerate() {
            if param.is_pack {
                let tail = params.len() - i - 1;
                let end = args.len().saturating_sub(tail);
                if end < ai {
                    return false;
                }
                if end == ai + 1 {
                    if let Some(MangleType::VariadicPack(items)) = args.get(ai) {
                        let valid = if param.non_type.is_some() {
                            items
                                .iter()
                                .all(|arg| self.raw_non_type_arg_is_closed(arg, params))
                        } else {
                            items
                                .iter()
                                .all(|arg| self.raw_type_is_materializable(arg, 0))
                        };
                        if !valid {
                            return false;
                        }
                        names.push(param.name.clone());
                        bound.push(MangleType::VariadicPack(items.clone()));
                        ai = end;
                        continue;
                    }
                }
                if param.non_type.is_some() {
                    if !args[ai..end]
                        .iter()
                        .all(|arg| self.raw_non_type_arg_is_closed(arg, params))
                    {
                        return false;
                    }
                } else if !args[ai..end]
                    .iter()
                    .all(|arg| self.raw_type_is_materializable(arg, 0))
                {
                    return false;
                }
                names.push(param.name.clone());
                bound.push(MangleType::VariadicPack(args[ai..end].to_vec()));
                ai = end;
                continue;
            }
            if let Some(arg) = args.get(ai) {
                if param.non_type.is_some() {
                    if !self.raw_non_type_arg_is_closed(arg, params) {
                        return false;
                    }
                } else if !self.raw_type_is_materializable(arg, 0) {
                    return false;
                }
                names.push(param.name.clone());
                bound.push(arg.clone());
                ai += 1;
                continue;
            }
            let Some(default) = param.default.as_ref() else {
                continue;
            };
            let value = substitute_type(default, &names, &bound);
            if param.non_type.is_some() {
                if !self.raw_non_type_arg_is_closed(&value, params) {
                    return false;
                }
            } else if !self.raw_type_is_materializable(&value, 0) {
                return false;
            }
            names.push(param.name.clone());
            bound.push(value);
        }
        true
    }

    fn raw_non_type_arg_is_closed(&self, arg: &MangleType, params: &[TemplateParam]) -> bool {
        match arg {
            MangleType::Class(name) => {
                let normalized = normalize_written_arg_text(name);
                if self.qualified_const_value(&normalized).is_some() {
                    return true;
                }
                !normalized.split("::").any(|segment| {
                    params
                        .iter()
                        .any(|param| !param.name.is_empty() && param.name == segment)
                })
            },
            MangleType::Template { name, args } => {
                !name.split("::").any(|segment| {
                    params
                        .iter()
                        .any(|param| !param.name.is_empty() && param.name == segment)
                }) && self.raw_template_id_args_are_materializable(name, args)
                    && args
                        .iter()
                        .all(|arg| self.raw_non_type_arg_is_closed(arg, params))
            },
            MangleType::TplMember { name, args, tail } => {
                let mut written = normalize_written_arg_text(name);
                for link in tail {
                    written.push_str("::");
                    written.push_str(&link.name);
                }
                if self.qualified_const_value(&written).is_some() {
                    return true;
                }
                !name.split("::").any(|segment| {
                    params
                        .iter()
                        .any(|param| !param.name.is_empty() && param.name == segment)
                }) && self.raw_template_id_args_are_materializable(name, args)
                    && args
                        .iter()
                        .all(|arg| self.raw_non_type_arg_is_closed(arg, params))
                    && tail.iter().all(|link| {
                        link.args
                            .iter()
                            .all(|arg| self.raw_non_type_arg_is_closed(arg, params))
                    })
            },
            MangleType::NtExpr(_, operands) => operands
                .iter()
                .all(|operand| self.raw_non_type_arg_is_closed(operand, params)),
            MangleType::VariadicPack(items) => items
                .iter()
                .all(|item| self.raw_non_type_arg_is_closed(item, params)),
            MangleType::Pointer { to, .. }
            | MangleType::Reference { to, .. }
            | MangleType::RvalueReference { to, .. }
            | MangleType::Qualified { to, .. }
            | MangleType::Complex(to)
            | MangleType::Array(to, _)
            | MangleType::ArrayDyn(to, _) => self.raw_non_type_arg_is_closed(to, params),
            MangleType::Function {
                ret,
                params: fn_params,
            } => {
                self.raw_non_type_arg_is_closed(ret, params)
                    && fn_params
                        .iter()
                        .all(|param| self.raw_non_type_arg_is_closed(param, params))
            },
            MangleType::MemberPointer { class, pointee, .. } => {
                self.raw_non_type_arg_is_closed(class, params)
                    && self.raw_non_type_arg_is_closed(pointee, params)
            },
            MangleType::MemberPtrConst { class, pointee, .. } => {
                self.raw_non_type_arg_is_closed(class, params)
                    && pointee
                        .as_ref()
                        .is_none_or(|pointee| self.raw_non_type_arg_is_closed(pointee, params))
            },
            MangleType::DecltypeOf(deferred) => deferred
                .denoted()
                .as_ref()
                .is_none_or(|ty| self.raw_non_type_arg_is_closed(ty, params)),
            _ => true,
        }
    }

    fn raw_type_is_materializable(&self, ty: &MangleType, depth: u32) -> bool {
        if depth >= MAX_RAW_TYPE_DEPTH {
            return true;
        }
        match ty {
            MangleType::Template { name, args } => {
                self.raw_template_id_args_are_materializable(name, args)
            },
            MangleType::TplMember { name, args, tail } => {
                self.raw_template_id_args_are_materializable(name, args)
                    && args
                        .iter()
                        .all(|arg| self.raw_type_is_materializable(arg, depth + 1))
                    && tail.iter().all(|link| {
                        link.args
                            .iter()
                            .all(|arg| self.raw_type_is_materializable(arg, depth + 1))
                    })
            },
            MangleType::Pointer { to, .. }
            | MangleType::Reference { to, .. }
            | MangleType::RvalueReference { to, .. }
            | MangleType::Qualified { to, .. }
            | MangleType::Complex(to)
            | MangleType::Array(to, _)
            | MangleType::ArrayDyn(to, _) => self.raw_type_is_materializable(to, depth + 1),
            MangleType::Function { ret, params } => {
                self.raw_type_is_materializable(ret, depth + 1)
                    && params
                        .iter()
                        .all(|param| self.raw_type_is_materializable(param, depth + 1))
            },
            MangleType::MemberPointer { class, pointee, .. } => {
                self.raw_type_is_materializable(class, depth + 1)
                    && self.raw_type_is_materializable(pointee, depth + 1)
            },
            MangleType::MemberPtrConst { class, pointee, .. } => {
                self.raw_type_is_materializable(class, depth + 1)
                    && pointee
                        .as_ref()
                        .is_none_or(|pointee| self.raw_type_is_materializable(pointee, depth + 1))
            },
            MangleType::VariadicPack(items) => items
                .iter()
                .all(|item| self.raw_type_is_materializable(item, depth + 1)),
            MangleType::NtExpr(_, operands) => operands
                .iter()
                .all(|operand| self.raw_type_is_materializable(operand, depth + 1)),
            MangleType::DecltypeOf(deferred) => deferred
                .denoted()
                .as_ref()
                .is_none_or(|ty| self.raw_type_is_materializable(ty, depth + 1)),
            _ => true,
        }
    }

    fn arg_matches_template_param(
        &self,
        param: &TemplateParam,
        arg: &MangleType,
        params: &[TemplateParam],
        depth: u32,
    ) -> bool {
        if param.non_type.is_some() && self.non_type_arg_is_unresolved(arg, params) {
            return false;
        }
        self.type_is_materializable(arg, depth)
    }

    fn non_type_arg_is_unresolved(&self, arg: &MangleType, params: &[TemplateParam]) -> bool {
        match arg {
            MangleType::TplMember { name, args, tail } => {
                let mut written = name.clone();
                for link in tail {
                    written.push_str("::");
                    written.push_str(&link.name);
                }
                if self.qualified_const_value(&written).is_some()
                    || (args.is_empty() && self.qualifier_is_not_a_type(name))
                {
                    return false;
                }
                if !self.tpl_member_args_are_materializable(name, args, tail, 0) {
                    return true;
                }
                match tail.as_slice() {
                    [link] if link.args.is_empty() => self
                        .class_member_constant(name, args, &link.name, 0)
                        .is_none(),
                    links if links.last().is_some_and(|link| link.args.is_empty()) => self
                        .class_member_chain_constant(name, args, links, 0)
                        .is_none(),
                    _ => true,
                }
            },
            MangleType::NtExpr(_, operands) => operands
                .iter()
                .any(|operand| self.non_type_arg_is_unresolved(operand, params)),
            MangleType::Class(name) => {
                let normalized = normalize_written_arg_text(name);
                if self.qualified_const_value(&normalized).is_some() {
                    return false;
                }
                let bare =
                    crate::cpp::sema::elaborated_tag_name(&normalized).unwrap_or(&normalized);
                params.iter().any(|param| {
                    !param.name.is_empty()
                        && bare
                            .split("::")
                            .any(|segment| segment == param.name.as_str())
                })
            },
            _ => false,
        }
    }

    fn member_link_args_are_materializable(
        &self,
        class: &ClassDecl,
        link: &TplSegment,
        depth: u32,
    ) -> bool {
        if link.args.is_empty() {
            return true;
        }
        let params = self.class_member_template_params(class, &link.name);
        if depth >= MAX_FOLD_DEPTH {
            return match params {
                Some(params) => self.raw_args_match_template_params(&params.params, &link.args),
                None => link
                    .args
                    .iter()
                    .all(|arg| self.raw_type_is_materializable(arg, 0)),
            };
        }
        if !link
            .args
            .iter()
            .all(|arg| self.type_is_materializable(arg, depth + 1))
        {
            return false;
        }
        let Some(params) = params else {
            return true;
        };
        if !self.args_match_template_params(&params.params, &link.args, depth + 1) {
            return false;
        }
        let folded = self.fold_args_inner(&link.args, depth + 1);
        self.args_match_template_params(&params.params, &folded, depth + 1)
    }

    fn normalize_member_link_args(
        &self,
        class: &ClassDecl,
        link: &TplSegment,
        depth: u32,
    ) -> Option<Vec<MangleType>> {
        if !self.member_link_args_are_materializable(class, link, depth) {
            return None;
        }
        if link.args.is_empty() {
            return Some(Vec::new());
        }
        let folded = self.fold_args_inner(&link.args, depth + 1);
        let Some(params) = self.class_member_template_params(class, &link.name) else {
            return Some(folded);
        };
        if params.params.iter().any(|param| param.is_pack)
            || params
                .params
                .iter()
                .skip(folded.len())
                .any(|param| param.default.is_none())
        {
            return Some(folded);
        }
        let td = TemplateDecl {
            name: link.name.clone(),
            param_names: params
                .params
                .iter()
                .map(|param| param.name.clone())
                .collect(),
            defaults: params
                .params
                .iter()
                .map(|param| param.default.clone())
                .collect(),
            requires: None,
            decl: CppDecl::Empty,
            is_variadic_param: params.params.iter().map(|param| param.is_pack).collect(),
            template_params: params.params.clone(),
            fn_param_defaults: Vec::new(),
            anchor: usize::MAX,
            explicit_spec_args: None,
            deduction_params: None,
        };
        Some(self.fill_slots(&td, &link.name, &folded, depth + 1))
    }

    fn class_member_template_params(&self, class: &ClassDecl, name: &str) -> Option<TemplateArgs> {
        self.find_class_member_template_params(class, name, &mut Vec::new(), 0)
    }

    fn find_class_member_template_params(
        &self,
        class: &ClassDecl,
        name: &str,
        seen: &mut Vec<String>,
        depth: u32,
    ) -> Option<TemplateArgs> {
        const MAX_BASE_DEPTH: u32 = 16;
        if depth >= MAX_BASE_DEPTH || seen.iter().any(|seen| seen == &class.name) {
            return None;
        }
        seen.push(class.name.clone());
        if let Some((_, Some(params))) = self.class_member_decl_here(class, name) {
            return Some(params.clone());
        }
        for base in &class.bases {
            let Some(base_class) = self.base_class_decl(base) else {
                continue;
            };
            if let Some(params) =
                self.find_class_member_template_params(&base_class, name, seen, depth + 1)
            {
                return Some(params);
            }
        }
        for owner in [class.name.clone(), short_name(&class.name).to_string()] {
            let qname = format!("{owner}::{name}");
            if let Some(params) = self.template_indices(&qname).iter().find_map(|&idx| {
                let td = &self.templates[idx];
                matches!(td.decl, CppDecl::Class(_) | CppDecl::Typedef { .. }).then(|| {
                    TemplateArgs {
                        params: td.template_params.clone(),
                        fn_param_defaults: Vec::new(),
                    }
                })
            }) {
                return Some(params);
            }
        }
        None
    }

    fn prepare_tpl_member(
        &self,
        name: &str,
        args: &[MangleType],
        tail: &[TplSegment],
        depth: u32,
    ) -> Option<(Vec<MangleType>, Vec<TplSegment>)> {
        if !self.template_id_args_are_materializable(name, args, depth + 1) {
            return None;
        }
        let normalized = self.normalize_template_id(name, args);
        let matched = self.matched_class_body(name, &normalized);
        let mut owner = match matched.0 {
            CppDecl::Class(class) => Some(class),
            _ => None,
        }
        .or_else(|| self.class_decl_named(name));
        let mut folded_tail = Vec::with_capacity(tail.len());
        for (i, link) in tail.iter().enumerate() {
            if let Some(class) = owner.as_ref() {
                let link_args = self.normalize_member_link_args(class, link, depth + 1)?;
                folded_tail.push(TplSegment::with_args(link.name.clone(), link_args));
                if i + 1 < tail.len() {
                    owner = self.member_link_instance(class, link);
                }
            } else {
                if !link
                    .args
                    .iter()
                    .all(|arg| self.type_is_materializable(arg, depth + 1))
                {
                    return None;
                }
                folded_tail.push(TplSegment::with_args(
                    link.name.clone(),
                    self.fold_args_inner(&link.args, depth + 1),
                ));
            }
        }
        Some((normalized, folded_tail))
    }

    fn tpl_member_args_are_materializable(
        &self,
        name: &str,
        args: &[MangleType],
        tail: &[TplSegment],
        depth: u32,
    ) -> bool {
        self.prepare_tpl_member(name, args, tail, depth).is_some()
    }

    pub(crate) fn non_type_expr_is_materializable(&self, ty: &MangleType) -> bool {
        !self.non_type_arg_is_unresolved(ty, &[])
    }

    pub(crate) fn type_is_materializable(&self, ty: &MangleType, depth: u32) -> bool {
        if depth >= MAX_FOLD_DEPTH {
            return self.raw_type_is_materializable(ty, 0);
        }
        match ty {
            MangleType::Template { name, args } => {
                self.template_id_args_are_materializable(name, args, depth + 1)
            },
            MangleType::TplMember { name, args, tail } => {
                self.tpl_member_args_are_materializable(name, args, tail, depth)
            },
            MangleType::Pointer { to, .. }
            | MangleType::Reference { to, .. }
            | MangleType::RvalueReference { to, .. }
            | MangleType::Qualified { to, .. }
            | MangleType::Complex(to)
            | MangleType::Array(to, _)
            | MangleType::ArrayDyn(to, _) => self.type_is_materializable(to, depth + 1),
            MangleType::Function { ret, params } => {
                self.type_is_materializable(ret, depth + 1)
                    && params
                        .iter()
                        .all(|param| self.type_is_materializable(param, depth + 1))
            },
            MangleType::MemberPointer { class, pointee, .. } => {
                self.type_is_materializable(class, depth + 1)
                    && self.type_is_materializable(pointee, depth + 1)
            },
            MangleType::MemberPtrConst { class, pointee, .. } => {
                self.type_is_materializable(class, depth + 1)
                    && pointee
                        .as_ref()
                        .is_none_or(|pointee| self.type_is_materializable(pointee, depth + 1))
            },
            MangleType::VariadicPack(items) => items
                .iter()
                .all(|item| self.type_is_materializable(item, depth + 1)),
            MangleType::NtExpr(_, operands) => operands
                .iter()
                .all(|operand| self.type_is_materializable(operand, depth + 1)),
            MangleType::DecltypeOf(deferred) => deferred
                .denoted()
                .as_ref()
                .is_none_or(|ty| self.type_is_materializable(ty, depth + 1)),
            _ => true,
        }
    }

    /// 解析模板实参 (默认实参填充 + requires 约束检查)
    /// 失败返回 None (约束不满足 / 实参个数不足) → SFINAE 跳过
    pub fn resolve_args(&self, td: &TemplateDecl, args: &[MangleType]) -> Option<Vec<MangleType>> {
        if !self.template_decl_args_are_materializable(td, args, 0) {
            return None;
        }
        // [temp.arg.nontype]: 依赖常量子式先进入解析后的实参表, 后面的默认实参
        // 填充 / requires 求值 / 实例 key 才都看到同一个值
        let args = self.fold_args(args);
        let mut resolved: Vec<MangleType> = Vec::new();
        // 包形参**吃掉多个实参** (`foo<int, double>` 对一个
        // `typename... T` 形参是 2 个实参 1 个形参), 故按形参逐个消耗实参游标,
        // 不能用 `args.get(i)` 按下标对齐 (那会把包后面的实参全部弄丢).
        let mut ai = 0usize;
        for (i, _p) in td.param_names.iter().enumerate() {
            let is_pack = td.is_variadic_param.get(i).copied().unwrap_or(false);
            if is_pack {
                // 包后面的非包形参还得给他们留够实参 (zip 规则的最小实现)
                let tail = td.param_names.len() - i - 1;
                let end = args.len().saturating_sub(tail);
                if end < ai {
                    return None; // 实参不足以覆盖后面的形参
                }
                let packed =
                    if end == ai + 1 && matches!(args.get(ai), Some(MangleType::VariadicPack(_))) {
                        // 已经是一个包 (如 `Types...` 模板实参 / 隐式推导结果): 直接吃下
                        args[ai].clone()
                    } else {
                        MangleType::VariadicPack(args[ai..end].to_vec())
                    };
                resolved.push(packed);
                ai = end;
                continue;
            }
            if let Some(a) = args.get(ai) {
                resolved.push(a.clone());
                ai += 1;
            } else if let Some(d) = self.default_at(td, i, &resolved, 0) {
                // D2xx: 与特化匹配 / 实例 key **同一个**默认实参真源: 默认里引用更早
                // 形参 (`bool HDP = SE`) 时代入的是本次已定型的实参, 不是形参名。
                resolved.push(d);
            } else if i == 0 && args.is_empty() {
                // 单默认形参模板 `template <typename T = int>` 且无实参
                {
                    let d = td.defaults.first().cloned().flatten()?;
                    resolved.push(d)
                }
            } else {
                return None; // 实参不足且无默认值
            }
        }
        if ai != args.len() {
            // 实参多于形参: 不是本模板的合法调用 (SFINAE 剔除该候选)
            return None;
        }
        if let Some(explicit) = &td.explicit_spec_args {
            let resolved_keys: Vec<String> = merge_expanded_args(&resolved)
                .iter()
                .map(type_key)
                .collect();
            let explicit_keys: Vec<String> =
                merge_expanded_args(explicit).iter().map(type_key).collect();
            if resolved_keys != explicit_keys {
                return None;
            }
        }
        // requires 约束求值 (概念过滤): 不满足 → 替换失败 → SFINAE 剔除候选
        if let Some(cond) = &td.requires {
            let mut ctx = crate::cpp::feature_degrade::SfinaeCtx::new();
            for (pn, pa) in td.param_names.iter().zip(resolved.iter()) {
                ctx.bind(pn.clone(), type_key(pa));
            }
            let verdict = self.evaluate_constraint(cond, &ctx);
            if std::env::var_os("DCC_TPL_DEBUG").is_some() {
                eprintln!(
                    "[tpl] requires {:?} 于 {}<{:?}> => {:?}",
                    cond,
                    td.name,
                    resolved.iter().map(type_key).collect::<Vec<_>>(),
                    verdict
                );
            }
            if !verdict.unwrap_or(true) {
                return None;
            }
        }
        Some(resolved)
    }

    /// 从调用实参类型推导模板实参 (隐式实例化)
    /// call_arg_tys: 调用点实参的 MangleType (由 lower 计算)
    ///
    /// 遵循 C++ `[temp.deduct.call]` 的关键子集:
    ///   1. 实参个数必须与函数形参个数一致 (否则不是本模板的合法调用);
    ///   2. 同一形参从不同实参推出不同结果 → 推导失败 (SFINAE 剔除候选);
    ///   3. 推不出的形参用默认实参兜底; 既推不出又无默认 → 失败;
    ///   4. 最后交给 `resolve_args` 填充默认 + 求值 `requires` (不满足 → None).
    pub fn deduce_args(
        &self,
        td: &TemplateDecl,
        call_arg_tys: &[MangleType],
    ) -> Option<Vec<MangleType>> {
        self.deduce_args_with_prefix(td, call_arg_tys, &[])
    }

    /// 第 18 轮（续 32）: 形参模式里**未限定**的类模板拼写按声明作用域补全。
    ///
    /// `ns` 是模板**声明**所在的限定链 (`ns::vec` 的 `ns`, 成员模板是属主类名)。
    /// 逐层由内向外问「这枚短名在该作用域里确有登记吗」, 命中才补 —— 与
    /// [`Self::canonical_name_in_scope`] 的「精确登记名」同一判据; 一路不命中就
    /// 原样保留 (全局模板与拼错的短名都保持旧行为)。只补 `Template` 节点, 模板
    /// 形参名本身是 `Class("T")`, 不参与。
    pub(crate) fn qualify_pattern_templates(&self, ty: &MangleType, ns: &str) -> MangleType {
        match ty {
            MangleType::Template { name, args } => {
                let name = if name.contains("::") {
                    name.clone()
                } else {
                    let mut scope = Some(ns);
                    let mut found = None;
                    while let Some(s) = scope {
                        let q = format!("{s}::{name}");
                        if self.has_declared_template_exact(&q) {
                            found = Some(q);
                            break;
                        }
                        scope = s.rfind("::").map(|i| &s[..i]);
                    }
                    found.unwrap_or_else(|| name.clone())
                };
                MangleType::Template {
                    name,
                    args: args
                        .iter()
                        .map(|a| self.qualify_pattern_templates(a, ns))
                        .collect(),
                }
            },
            MangleType::Pointer { to_cv, to } => {
                MangleType::ptr_cv(*to_cv, Box::new(self.qualify_pattern_templates(to, ns)))
            },
            MangleType::Reference { to_cv, to } => {
                MangleType::lref_cv(*to_cv, Box::new(self.qualify_pattern_templates(to, ns)))
            },
            MangleType::RvalueReference { to_cv, to } => {
                MangleType::rref_cv(*to_cv, Box::new(self.qualify_pattern_templates(to, ns)))
            },
            MangleType::Qualified { cv, to } => {
                MangleType::qualified(*cv, Box::new(self.qualify_pattern_templates(to, ns)))
            },
            MangleType::Array(t, n) => {
                MangleType::Array(Box::new(self.qualify_pattern_templates(t, ns)), *n)
            },
            MangleType::ArrayDyn(t, b) => {
                MangleType::ArrayDyn(Box::new(self.qualify_pattern_templates(t, ns)), b.clone())
            },
            MangleType::Function { ret, params } => MangleType::Function {
                ret: Box::new(self.qualify_pattern_templates(ret, ns)),
                params: params
                    .iter()
                    .map(|p| self.qualify_pattern_templates(p, ns))
                    .collect(),
            },
            MangleType::VariadicPack(ps) => MangleType::VariadicPack(
                ps.iter()
                    .map(|p| self.qualify_pattern_templates(p, ns))
                    .collect(),
            ),
            other => other.clone(),
        }
    }

    /// 声明侧**精确**登记名是否存在 (三张有体的表; `fwd_class_templates` 按短名
    /// 索引, 不参与限定名这一问, 与 [`Self::has_bare_declaration`] 同一口径)。
    fn has_declared_template_exact(&self, name: &str) -> bool {
        self.has_template_exact(name)
            || self.partials.iter().any(|p| p.name == name)
            || self.full_specs.iter().any(|f| f.name == name)
    }

    /// 第 18 轮（续 32）[basic.lookup.argdep] + [temp.deduct.call]: 把一次**非限定**
    /// 自由函数调用解析到注册表里能推导出的那枚**函数模板实例**。
    ///
    /// `namespaces` 是实参类型的关联命名空间 ([basic.lookup.argdep]/2, 内层在前),
    /// 由调用方给出 —— native 从 `TplEnv` 的类型推, sema 从 `CxxType` 推, 两侧
    /// 都只交一份名字表, 解析本身在这里只有一处。候选顺序是「裸名 (全局作用域里
    /// 的登记) → 各关联命名空间」: 普通非限定查找命中时 ADL 不改变结论, 所以裸名先试。
    ///
    /// 返回 `(模板登记名, 候选下标, 折叠后的实参表)`。实例 C 名由
    /// [`fn_instance_c_name`] 与 native 的 `folded_fn_inst_c_name` 用**同一份**
    /// `fold_args` 拼出, 于是 native 的单态化与 sema 的消费不可能各拼一个名字。
    ///
    /// 候选名按**登记名逐字**匹配 (走 [`Self::deduce_for_call_exact`]), 不做
    /// `canonical_name` 的短名归一: 这是 ADL 的判据 —— 关联命名空间之外的同名
    /// 模板不得参与。`namespaces` 由调用方按「词法外层链 → 关联命名空间」排好,
    /// 裸名 (`name` 本身) 表示全局作用域里确有这一条登记。
    pub fn free_call_instance(
        &self,
        name: &str,
        arg_tys: &[MangleType],
        namespaces: &[String],
    ) -> Option<(String, usize, Vec<MangleType>)> {
        let mut cands: Vec<String> = vec![name.to_string()];
        if !name.contains("::") {
            for ns in namespaces {
                if ns.is_empty() {
                    continue;
                }
                let q = format!("{ns}::{name}");
                if !cands.contains(&q) {
                    cands.push(q);
                }
            }
        }
        for cand in cands {
            if let Some((idx, args)) = self.deduce_for_call_exact(&cand, arg_tys) {
                let folded = self.fold_args(&args);
                return Some((cand, idx, folded));
            }
        }
        None
    }

    /// [`Self::deduce_args`] 的带前缀形态 (D222)。
    ///
    /// [temp.arg.explicit]/3: 函数模板的显式实参表**可以只给前缀** —— 未显式给出的
    /// 尾部形参按普通调用一样从实参类型推导; 显式给出的那些**不再推导**, 而若推导
    /// 结果与显式值不同则候选不可行 (deduction fails)。这里因此把前缀直接**作为已知
    /// 绑定注入**同一条 `collect_bindings` → 默认值 → `resolve_args` 流程:
    /// 已绑定的槽位由 [`Self::deduced_for`] 取到显式值, 推导若给出**不同**值就是它
    /// 既有的冲突失败, 两种来源共用一个真源, 不另写第二份推导机。
    fn deduce_args_with_prefix(
        &self,
        td: &TemplateDecl,
        call_arg_tys: &[MangleType],
        prefix: &[MangleType],
    ) -> Option<Vec<MangleType>> {
        // G(opts-diagnostic): 调用实参类型里的依赖非类型子式必须先折成 `NonType(v)`。
        // `parse_enum_value<EnumType, size_t NumValues>` 的尾部非类型形参 `NumValues`
        // 只出现在**函数形参类型** `std::array<…, NumValues>` 的边界位; 它的推导完全
        // 依赖调用实参 `value_names` 的类型 `std::array<…, (size_t)E::num_versions>` 那个
        // 边界被折成 `NonType(2)`。不折的话 `collect_bindings` 拿到的是未折的
        // `NtExpr`/`TplMember`, 与形参位的 `Class("NumValues")` 永远合不上 → 候选全体
        // 按「替换失败」剔除 → 调用点不被单态化 → 下游 `incomplete type`。
        let call_arg_tys: Vec<MangleType> = call_arg_tys
            .iter()
            // 第 18 轮（续 12）: 先还原「实例类名 → class-template-id」再折叠。
            // `TplEnv` 里的类型已经被 `index_class` 折成实例名 (见
            // [`Self::unfold_instance_type`]), 不还原时 `poly_int<N,C>` 这类形参
            // 一个绑定都收不到 (`maybe_ne` 全族候选被剔除)。
            .map(|t| self.fold_arg(&self.unfold_instance_type(t), 0))
            .collect();
        // 从函数参数类型推导: 形参类型中出现的形参名 ← 实参类型
        let fn_params: Vec<MangleType> = if let Some(params) = &td.deduction_params {
            params.clone()
        } else {
            match &td.decl {
                CppDecl::FreeFn { params, .. } => params.iter().map(|(_, t)| t.clone()).collect(),
                // D376 [temp.deduct.call]: 类外定义的成员函数模板 (`Tpl<A>::m`) 在 AST 里是
                // `MemberFn` (类内声明那条是 `FreeFn`, D273), 推导看的都是**书写形参表**;
                // 漏这一臂时 `deduce_for_call` 对实例类名键的候选恒返回 None。
                CppDecl::MemberFn { params, .. } => params.iter().map(|(_, t)| t.clone()).collect(),
                // D413: 构造函数模板的形参表与自由函数同形，推导同法（[over.match.funcs]/6:
                // 候选的函数类型就是书写的那张形参表）。
                CppDecl::Ctor { params, .. } => params.iter().map(|(_, t)| t.clone()).collect(),
                // D374: 非成员运算符模板的形参表同样直接参与推导 —— 运算符调用点
                // 只是「实参表 = (左操作数, 右操作数)」的普通调用 ([over.match.oper]/3.2)。
                CppDecl::OperatorFn {
                    class: None,
                    params,
                    ..
                } => params.iter().map(|(_, t)| t.clone()).collect(),
                _ => return None,
            }
        };
        // 第 18 轮（续 32）[temp.deduct.call]/1: 形参表里**未限定**的类模板拼写必须
        // 先按模板**声明所在命名空间**补全, 否则模式侧与实参侧是两个身份。
        // 实参侧的 `unfold_instance_type` 用 `instance_identity` 还原出的主模板名
        // 是**登记名** (`ns::vec`), 而 `namespace ns` 里写的形参 `vec<T>` 在 AST 里
        // 只有短名 —— 两侧比较 (`nondependent_template_args_match` 与
        // `collect_bindings_at` 的 Template-Template 臂) 因此永远不等, 候选被整批
        // 按替换失败剔除: 实测 `ns::vec<int> *v; id (v)` 报
        // `no matching function for call to 'id(r_p_t_ns_vec_int)'`。补全只认
        // **精确登记名** (声明侧确有 `ns::vec`), 不猜、也不动已带前缀的写法。
        let fn_params: Vec<MangleType> = match td.name.rfind("::").map(|i| td.name[..i].to_string())
        {
            Some(ns) => fn_params
                .iter()
                .map(|t| self.qualify_pattern_templates(t, &ns))
                .collect(),
            None => fn_params,
        };
        if fn_params.len() != call_arg_tys.len()
            && !fn_params
                .iter()
                .any(|t| matches!(t, MangleType::VariadicPack(_)))
        {
            // D111: 元数不一致时, 只允许一种少给实参的合法情形 —— 被省略的**每个**尾部
            // 形参都带一个已解析(可补齐)的默认表达式。这样 deduce 放行后, native 调用点
            // 一定能拿到并补上那些缺省实参, 不会因缺参读到垃圾 (静默错值)。不满足者
            // (无默认 / 默认不可解析 / 本注册路径未携带默认表) 一律硬拒: 宁可假阴性
            // (把 g++ 合法的少实参调用也拒了), 绝不放宽到静默错值 (实测 v3 gcc r=15 / dcc
            // 若不补值会 r=14)。旧「回退(红线)」的无条件 return None 已由本保守 gate 取代。
            let defaults_ok = fn_params.len() > call_arg_tys.len()
                && td.fn_param_defaults.len() == fn_params.len()
                && td.fn_param_defaults[call_arg_tys.len()..]
                    .iter()
                    .all(|d| d.has_leaf());
            if !defaults_ok {
                return None;
            }
        }
        // 形参逐个消耗实参游标; `Args... args` 形态的包形参吃掉
        // 它后面的所有实参 (除留给后面非包形参的那些).
        let has_pack = fn_params
            .iter()
            .any(|t| matches!(t, MangleType::VariadicPack(_)));
        // D222: 显式前缀 = 这些形参的已知绑定, 后续推导不得覆盖它
        // (给出不同值即冲突 -> 候选不可行, 见本函数文档)。
        let mut bindings: Vec<(String, MangleType)> = prefix
            .iter()
            .enumerate()
            .take(td.param_names.len())
            .map(|(i, t)| (td.param_names[i].clone(), t.clone()))
            .collect();
        let mut pi = 0usize;
        let mut ci = 0usize;
        while pi < fn_params.len() {
            if let MangleType::VariadicPack(pat) = &fn_params[pi] {
                let tail = fn_params.len() - pi - 1;
                let end = call_arg_tys.len().saturating_sub(tail);
                if end < ci {
                    return None;
                }
                bind_pack(pat, &call_arg_tys[ci..end], &td.param_names, &mut bindings);
                ci = end;
            } else {
                if ci >= call_arg_tys.len() {
                    // D111(B-1): 该形参被调用点省略 —— 只允许可安据补齐的省略:
                    //   (a) 形参表不含变参包 (含包时 native 无法用 args.len() 倒推
                    //       被省略的尾部槽位、会漏补/错补 -> 静默错值; 真实语料如 neg_p 均无包),
                    //   (b) 该形参确实带一个已解析(可补齐)的 Some 默认。
                    // 上面的元数 gate 在含包时会被整体旁路, 故必须在此逐参自守; 不满足即剔除
                    // 候选 (宁可保守硬拒, 绝不发出缺参调用)。省略段全 Some 后 native 才能逐位补齐。
                    let omitted_ok = !has_pack
                        && td.fn_param_defaults.len() == fn_params.len()
                        && td.fn_param_defaults.get(pi).is_some_and(|d| d.has_leaf());
                    if !omitted_ok {
                        return None;
                    }
                    pi += 1;
                    continue;
                }
                // [temp.deduct.call]/1: 先否决「非依赖模板实参位对不上」的候选,
                // 再收绑定 —— 详见 nondependent_template_args_match 的文档。
                if !nondependent_template_args_match(
                    self,
                    &fn_params[pi],
                    &call_arg_tys[ci],
                    &td.param_names,
                ) {
                    return None;
                }
                collect_bindings(&fn_params[pi], &call_arg_tys[ci], &td.param_names, &mut bindings);
                ci += 1;
            }
            pi += 1;
        }
        if ci != call_arg_tys.len() {
            // 实参多于形参 (且没有包形参吃掉他们): 不是本模板的合法调用
            return None;
        }
        // 生成实参 (按形参顺序; 未推导出的用默认或失败)
        let mut args: Vec<MangleType> = Vec::new();
        for (i, pn) in td.param_names.iter().enumerate() {
            match Self::deduced_for(&bindings, pn) {
                Some(a) => args.push(a),
                None => {
                    // 包形参未被推导 = **空包** (`f()` 对 `A... a` 合法),
                    // 不能当成"推不出"而剔除候选.
                    if td.is_variadic_param.get(i).copied().unwrap_or(false) {
                        args.push(MangleType::VariadicPack(Vec::new()));
                        continue;
                    }
                    let d = td.defaults.get(i).cloned().flatten()?;
                    args.push(d);
                },
            }
        }
        self.resolve_args(td, &args)
    }

    /// 取某个形参的推导结果; 多处以不同结果被绑定则返回 None (推导冲突).
    fn deduced_for(bindings: &[(String, MangleType)], name: &str) -> Option<MangleType> {
        let mut found: Option<MangleType> = None;
        for (b, a) in bindings {
            if b != name {
                continue;
            }
            match &found {
                None => found = Some(a.clone()),
                Some(prev) if prev == a => {},
                Some(_) => return None,
            }
        }
        found
    }

    /// 显式模板实参规范化: 填充默认实参 + 求值 `requires`.
    /// 返回 `(候选下标, 实参表)`; None 表示该名字下所有候选都不可行
    /// (约束不满足 / 实参过多或不足且无默认), 调用方必须按 SFINAE 静默跳过,
    /// 不得报硬错误.
    ///
    /// [temp.deduct]/8: 除了 `requires` 不满足, **依赖名在代入后不存在**也是
    /// 替换失败 (`enable_if<false, int>::type` 里没有 `type`)。那个失败发生在
    /// 签名上, 不报到这里就会变成下游的 `unknown class type` 硬错。
    pub fn normalize_args(
        &self,
        name: &str,
        args: &[MangleType],
    ) -> Option<(usize, Vec<MangleType>)> {
        self.call_candidates_named(name)
            .into_iter()
            .find_map(|(i, td)| {
                let r = self.resolve_args(td, args)?;
                if !self.signature_is_viable(td, &r) {
                    return None;
                }
                Some((i, r))
            })
    }

    /// [`Self::normalize_args`] 的**部分显式实参**形态 (D222, [temp.arg.explicit]/3)。
    ///
    /// `explicit_args` 是调用点写出来的那段前缀 (可短于形参表), `call_arg_tys` 是
    /// 调用实参的类型, 用于推导剩下的尾部形参。仅在 `explicit_args` 短于形参表时
    /// 尝试 —— 全元数与「省略带默认值的尾部」仍归 [`Self::normalize_args`]
    /// (它同时管 `requires` 与默认实参), 两条路不互相抢先。
    pub fn normalize_args_partial(
        &self,
        name: &str,
        explicit_args: &[MangleType],
        call_arg_tys: &[MangleType],
    ) -> Option<(usize, Vec<MangleType>)> {
        self.call_candidates_named(name)
            .into_iter()
            .find_map(|(i, td)| {
                if explicit_args.len() >= td.param_names.len() {
                    return None;
                }
                let r = self.deduce_args_with_prefix(td, call_arg_tys, explicit_args)?;
                if !self.signature_is_viable(td, &r) {
                    return None;
                }
                Some((i, r))
            })
    }

    /// D279 [over.match.viable]/1 + [over.match.funcs]/1: 函数模板候选要**可行**,
    /// 它的声明符形参表必须能接收调用实参。既有 `normalize_args` 只看模板形参元数
    /// (`resolve_args`) 与签名里的依赖名是否存在 (`signature_is_viable`), 两者都与
    /// 函数形参表无关, 于是同名重载里形参完全不同的那支会被选中。
    ///
    /// 实测 `/tmp/d278/o1.cpp` (GCC 全树 `is_a / as_a / dyn_cast / safe_as_a` 的形状):
    /// `machmode.h:371` 的 `template <typename T> bool is_a (machine_mode)` 与
    /// rtl 侧的 `template <typename T> bool is_a (rtx_expr_list *)` 同名, 调用
    /// `is_a<rtx_expr_list *> (rtx)` 命中了 **machine_mode** 那支, 随后它的体里
    /// `T::includes_p` 的 `T` 代入成指针类型, 报
    /// `'T' not found in qualified name` —— 这正是 generator 榜首 18 只 TU 的停在点上。
    ///
    /// `arg_tys` 里 `None` = 这个位置的实参类型推不出来 (既有代码同样推不出来就保守
    /// 不动), 该位置**不参与否决**; 判据只在「两侧都是类族/指向类族的指针引用而类型不同」
    /// 这种确定不可行的形状上否决, 其余一律放行, 免得把合法调用踢光。
    /// `arg_tys`: 实参的**类型** (供 [over.match.viable] 那一圈逐位比对)。
    /// `deduce_arg_tys`: 实参的**类型 + 值类别** (供 [temp.deduct.call] 那一圈推导) ——
    /// D1103: 转发引用遇左值实参须推成 `U&`, 值类别不进可行性那一圈。
    pub fn normalize_args_for_call(
        &self,
        name: &str,
        args: &[MangleType],
        arg_tys: &[Option<MangleType>],
        deduce_arg_tys: &[Option<MangleType>],
    ) -> Option<(usize, Vec<MangleType>)> {
        let candidates = self.call_candidates_named(name);
        let normalize = |allow_derived_to_base: bool| {
            candidates.iter().find_map(|(i, td)| {
                let r = self.resolve_args(td, args)?;
                if !self.signature_is_viable(td, &r) {
                    return None;
                }
                if !self.params_accept_call_args(td, &r, arg_tys, allow_derived_to_base) {
                    return None;
                }
                // D1060 [temp.arg.explicit]/3: 显式实参只覆盖前缀、尾部是形参包、
                // 且调用实参类型都推得出时, `resolve_args` 用**空包**填尾部 (它不从调用
                // 实参推包), 实例形参变成 0 个 —— `::make_unique<T>(x)` 静默丢掉实参。
                // 三条件合取时改道前缀推导, 让 [temp.deduct.call] 把包推出来;
                // 自由函数与成员模板共用这一座。
                let has_empty_pack = r
                    .iter()
                    .any(|a| matches!(a, MangleType::VariadicPack(v) if v.is_empty()));
                let all_known: Option<Vec<MangleType>> = deduce_arg_tys.iter().cloned().collect();
                if has_empty_pack && !arg_tys.is_empty() {
                    if let Some(known) = all_known {
                        if let Some(p) = self.normalize_args_partial(name, args, &known) {
                            return Some(self.prefer_definition(name, p));
                        }
                    }
                }
                Some((*i, r))
            })
        };
        normalize(false).or_else(|| normalize(true))
    }

    /// [`Self::normalize_args_for_call`] 的形参表那一步: 把模板实参代入形参类型
    /// (真源 [`substitute_type`], 与实例化同一份), 再逐位与调用实参的类型比对。
    fn params_accept_call_args(
        &self,
        td: &TemplateDecl,
        resolved: &[MangleType],
        arg_tys: &[Option<MangleType>],
        allow_derived_to_base: bool,
    ) -> bool {
        let params = match &td.decl {
            CppDecl::FreeFn { params, .. } => params,
            // 类模板候选不在调用点选, 交回既有路径
            _ => return true,
        };
        // D374 [over.match.viable]/1: 多给的实参必须有处安放 (形参包或 C 省略号)。
        // 下面只按已有实参逐位配对, 形参只有 1 个时 `is_a <scalar_int_mode> (mode,
        // &int_mode)` (gcc/machmode.h:1105) 也会判可行, 于是选中 1 形参的
        // `is_a (machine_mode)`, 下游报 `too many arguments to function`。真正的候选
        // 是 2 形参的 `is_a (machine_mode, U *)`, 由前缀推导分支接手。
        if arg_tys.len() > params.len()
            && !params
                .iter()
                .any(|(_, t)| matches!(t, MangleType::VariadicPack(_) | MangleType::Ellipsis))
        {
            return false;
        }
        if arg_tys.iter().all(|t| t.is_none()) {
            return true;
        }
        // 少给的尾部实参必须都有默认 —— 这条既有守卫负责 (native 的 D111(M-1) 段),
        // 这里只按已有的实参逐位配对, 不重复判元数。
        for (i, aty) in arg_tys.iter().enumerate().take(params.len()) {
            let Some(aty) = aty else { continue };
            let pty = substitute_type(&params[i].1, &td.param_names, resolved);
            // 两侧先折别名 ([dcl.typedef]/1: 别名与目标类型是同一个类型)。
            // `call_arg_compatible` 是按**名字**比类族的保守判据, 不折就会把
            // 「形参写别名 / 实参推成目标」或反过来误判成两个不同类, 从而否掉
            // 一条合法候选 (D374 `dyn_cast` 的 `const opt_mode<U>&` vs
            // `typedef opt_mode<machine_mode> opt_machine_mode` 就是这一形)。
            let pty = self.fold_arg(&pty, 0);
            let aty = self.fold_arg(aty, 0);
            // [over.best.ics]/1: 用户定义转换序列同样是合法的隐式转换序列。D279 那条
            // 「类族名不同 ⇒ 确定不可行」的判据只有在**确实没有转换函数**时才成立 ——
            // `as_a<T>(machine_mode)` 收一枚 `scalar_mode` (带 `operator machine_mode ()`)
            // 就是这一形: 两枚类族名不同, 但实参类声明了到形参类型的转换函数。
            // 少了这一问, 显式实参表的全元数候选被误剪 ⇒ `all template candidates were
            // excluded` (GCC `gcc/c/c-typeck.cc` 的 `FLOAT_MODE_FORMAT` 族)。
            if !call_arg_compatible(&pty, &aty)
                && !self.class_arg_converts_to(&pty, &aty)
                && !(allow_derived_to_base && self.class_ref_derives_to_param(&pty, &aty))
            {
                return false;
            }
        }
        true
    }

    /// [class.conv.fct]/1 + [over.best.ics]/1: 实参是**类值**、且该类声明了到形参类型的
    /// 用户定义转换函数时, 这一格**可行** (隐式转换序列里的用户定义转换)。
    ///
    /// 只放行「类值 ← 类值」这一形: 指针 / 引用 / 数组那几条轴由
    /// [`call_arg_compatible`] 的确定性判据负责 (D279 的
    /// `is_a <rtx_expr_list *> (rtx)` 正是靠它剪掉的, 那一形的实参是指针)。
    /// 转换目标按 [`Self::fold_arg`] 折别名后逐字比 —— 与推导、可行性两侧共用同一份
    /// 类型身份, 不另写第二套等价。
    fn class_arg_converts_to(&self, param: &MangleType, arg: &MangleType) -> bool {
        fn peel(t: &MangleType) -> &MangleType {
            match t {
                MangleType::Qualified { to, .. }
                | MangleType::Reference { to, .. }
                | MangleType::RvalueReference { to, .. } => peel(to),
                other => other,
            }
        }
        let MangleType::Class(raw) = peel(arg) else {
            return false;
        };
        // 与 [`Self::class_identity`] 同一口径: 书写名可以带 elaborated tag, 表键是裸名。
        let n = crate::cpp::sema::elaborated_tag_name(raw).unwrap_or(raw.as_str());
        let Some(info) = self
            .plain_classes
            .get(n)
            .or_else(|| self.plain_classes.get(short_name(n)))
        else {
            return false;
        };
        let p = self.fold_arg(peel(param), 0);
        info.conv_targets.iter().any(|t| self.fold_arg(t, 0) == p)
    }

    fn class_ref_derives_to_param(&self, param: &MangleType, arg: &MangleType) -> bool {
        fn ref_cv(t: &MangleType) -> Option<crate::cpp::mangle::CvBits> {
            match t {
                MangleType::Reference { to_cv, .. } | MangleType::RvalueReference { to_cv, .. } => {
                    Some(*to_cv)
                },
                _ => None,
            }
        }
        fn peel(t: &MangleType) -> &MangleType {
            match t {
                MangleType::Qualified { to, .. }
                | MangleType::Reference { to, .. }
                | MangleType::RvalueReference { to, .. } => peel(to),
                other => other,
            }
        }
        let (Some(pcv), Some(acv)) = (ref_cv(param), ref_cv(arg)) else {
            return false;
        };
        if !pcv.covers(acv) {
            return false;
        }
        let (Some(p), Some(a)) =
            (self.class_identity(peel(param), 0), self.class_identity(peel(arg), 0))
        else {
            return false;
        };
        p.0 != a.0 && self.derives_from(&a, &p.0, 0)
    }

    /// D282 [temp.decls]/1.2 + [temp.inst]/1: 类模板实例的**成员模板**本身也是模板,
    /// 只在被调用时才实例化。注册表里已有的那条成员模板条目来自源 AST (前缀是源类名
    /// `is_a_helper`, 函数类型里还留着裸形参 `T`), 它与某一枚实例的 `cast` 不是同一个
    /// 实体 —— 实例类形参已折成具体类型, 只剩成员模板自己的 `U` 待推。这里以**实例类名**
    /// 为前缀补登记, 调用点才可能按 `__dcc_template_is_a_helper_p_rtx_expr_list::cast`
    /// 找到唯一候选并单态化 (书写形态见 `native.rs` 的 `fn_call_site` 支 (c))。
    ///
    /// 只登记**类体内已定义**的那几条: 只声明不定义的成员模板 (`is-a.h:196` 的 `test`)
    /// 依 [temp.inst]/1 不触发实例化, 它的实体来自「某个特化的类外定义」那一形, 由
    /// `sema::build_out_of_line_member_fn` + D281 并回宿主类作用域。把声明也登记进来就
    /// 会产出「有引用无定义」的实例 (D253 实测过的同一件事)。
    pub fn register_instance_member_templates(&mut self, class_name: &str, c: &ClassDecl) {
        for m in &c.members {
            let CppDecl::Template {
                params,
                requires,
                decl,
                ..
            } = m
            else {
                continue;
            };
            if decl_body_is_decl_only(decl) {
                continue;
            }
            let short = match &**decl {
                // 第 18 轮（续 28）: `template <…> friend …` 是**友元**声明，不是本
                // 实例的成员模板 —— 按成员模板登记会让它在类作用域里被当成可调用
                // 候选（访问权也不该由这条路径授予）。友元模板按名记在
                // `ClassInfo::friend_fn_templates`（sema）。
                CppDecl::MemberFn {
                    is_friend: true, ..
                } => continue,
                CppDecl::FreeFn { name, .. } | CppDecl::MemberFn { name, .. } => name.clone(),
                // D413: 实例类的**构造函数模板**也要进注册表，键与 `decl_from` 那条
                // `{class}::ctor` 同形（实例 AST 由 `substitute_decl` 的 Ctor 臂重建，
                // `class` 字段已是实例类名，于是这里不需要再拼一遍）。修前这一支
                // `_ => continue` 直接丢掉，`generic<storage> g = 5;` 因此只能撞
                // 「标量转非标量」那条硬错。
                CppDecl::Ctor { .. } => "ctor".to_string(),
                // D616 [temp.decls]/1.2: 成员**类**模板同样是实例的成员模板。
                // 修前这支 `_ => continue` 丢掉整族 (`template <int V> struct Box`)
                // ⇒ 实例体里的裸写 `Box<4>` 只能落到注册表按 TU 唯一性归一那条路
                // (实测无关类也有 `Box` 时静默绑到那一枚, 读 4000)。
                CppDecl::Class(c) => c.name.clone(),
                // 成员**运算符模板** (典型: 函数对象 `template<class A,class B>
                // bool operator()(A const&,B const&)`)。修前这支 `_ => continue`
                // 直接丢掉, 于是 `std::sort(first,last)` 的默认比较器
                // `__dcc_algo_detail::less_op<It>` 实例里 `operator()` 永不登记,
                // sema 按 "operatorcl" 查类作用域落空, 报 `no matching function
                // for call to object of type ...` (实测 ruler.cc 首错)。键与
                // sema 的 `sym_name` / parser 的 `member_access_key` 同一公式。
                CppDecl::OperatorFn { op, .. } => format!("operator{}", op.identity_suffix()),
                _ => continue,
            };
            // 同一枚实例可能被多次请求 (`instantiate_class` 走缓存返回同一份 AST)。
            // 成员模板登记**必须幂等**: `register_with_prefix` 里的指纹去重会
            // `templates.retain(...)`, 一旦真删了东西, 之后所有候选下标全部错位,
            // 已发出去的 `idx` 就指向别的函数。已登记过就跳过, 不进那条路。
            //
            // D460: 但「已登记过」不能按**裸候选名**问。构造模板的候选名固定
            // `{class}::ctor` ([over.load] 的「名字 + 函数类型」口径), 于是同类里
            // 第二条构造模板总与第一条同名 —— 裸名守卫把它当成重复直接丢掉。
            // 实测 `template <class S> struct GW { GW() {} template <class T> GW (const T&);
            // template <class T> GW (const T&, unsigned); };` 的实例里
            // `cands=1` 且那条候选对 `(GW&, unsigned)` 推不动 (`why=deduce_none`)，
            // 而 `gcc/wide-int.h:784` 的 `generic_wide_int (const T &, unsigned int)`
            // 正是被丢掉的第二枚 ⇒ generator 21 枚 TU 同一条首错。
            // 改成按**指纹**问：同一实体的两种书写仍然一次到位（不进那条会 `retain`
            // 的退路），同名不同形的重载则各自登记。
            // D(wide-int): 实例类的成员**运算符模板**在实例 AST 里带着
            // `class: Some(实例名)` (`substitute_decl` 的 OperatorFn 臂原样带过宿主),
            // 而 `decl_from` 只收**非成员**运算符模板 (`class: None`) —— 成员运算符的
            // 身份是「宿主类里的一个成员」, 不能当自由函数单态化。这里**不**eager 登记:
            // 每枚实例都登记会让 `register_with_prefix` 的指纹 `retain` 把注册表变成
            // O(n²) 扫描 (实测 gimple-parser 从 793 s 涨到 53 min 仍未结束)。
            // 赋值家族按需走 [`Self::register_instance_operator_template`]。
            let full = format!("{class_name}::{short}");
            let dup = self.has_template_fingerprint_of(class_name, params, requires, decl);
            if dup {
                if std::env::var("DCC_TPL_DEBUG").is_ok() {
                    eprintln!("[tpl] memtpldup {full} (同一指纹已在表里, 跳过)");
                }
                continue;
            }
            self.register_with_prefix(class_name, params, requires, decl);
        }
    }

    /// D(wide-int) [temp.inst]/1: 按需把**实例类**的一枚成员运算符模板登记到
    /// `{实例}::{operator码}` 键下 (典型 `generic_wide_int<…>::operator|=`)。
    ///
    /// 与 [`Self::register_instance_member_templates`] 同一口径, 但**只**处理被真正
    /// 用到的那个运算符: `a op= b` 才要求它的特化, 而每枚实例 eager 登记全部运算符
    /// 会在大 TU 上触发 O(n²) 的表扫描 (见上面那段注释)。实例 AST 里该成员的
    /// `class` 是实例名, 登记前清空克隆上的那一格 —— 宿主已经由 `class_name` 给出。
    /// 登记过的 (实例, 成员) 记在 `registered_instance_ops` 里, 同一用点反复出现时
    /// 不再重扫。
    pub fn register_instance_operator_template(&mut self, class_name: &str, member: &str) -> bool {
        let key = (class_name.to_string(), member.to_string());
        if self.registered_instance_ops.contains(&key) {
            return true;
        }
        let Some(c) = self.class_decl_named(class_name) else {
            return false;
        };
        for m in &c.members {
            let CppDecl::Template {
                params,
                requires,
                decl,
                ..
            } = m
            else {
                continue;
            };
            let code = match &**decl {
                CppDecl::OperatorFn { op, .. } => format!("operator{}", op.identity_suffix()),
                _ => continue,
            };
            if code != member {
                continue;
            }
            let mut d = (**decl).clone();
            if let CppDecl::OperatorFn { class, .. } = &mut d {
                *class = None;
            }
            self.register_with_prefix(class_name, params, requires, &d);
            self.registered_instance_ops.insert(key);
            return true;
        }
        false
    }

    /// D204 [temp.inst]/1: 调用点走查可能早于基类实例产出 —— 派生实例的成员模板
    /// 调用沿基类链问属主时, 基类那枚实例刚成体却还没登记它自己的成员模板,
    /// 于是这一格如实答「找不到」, 调用点被放弃改写并漏到 sema
    /// (`identifier '…' is not a value (类别 class)`)。
    ///
    /// 这里只对**缓存里已经存在**的实例类体重跑一次幂等登记
    /// ([`Self::register_instance_member_templates`] 自带指纹去重): 不新建实例、
    /// 不改任何落位、不按裸名猜属主。基类实例真的还没产出时答不出就是答不出,
    /// 调用点仍按既有路径原样交回, 绝不静默绑到别的类上。
    pub fn refresh_instance_member_templates(&mut self) {
        let bodies: Vec<(String, crate::cpp::parser::ClassDecl)> = self
            .inst_cache
            .values()
            .filter_map(|d| match d {
                CppDecl::Class(c) if is_instance_class_name(&c.name) => {
                    Some((c.name.clone(), c.clone()))
                },
                _ => None,
            })
            .collect();
        for (name, c) in &bodies {
            self.register_instance_member_templates(name, c);
        }
    }

    /// [temp.deduct]/8: 候选的**签名** (返回类型 + 形参类型 + 被用到的默认实参)
    /// 代入实参后, 其中的依赖名 `X<Args>::member` 必须能在选中的特化体里找到;
    /// 找不到则该候选不可行 (SFINAE 剔除), 而不是拉到下游报错。
    ///
    /// 拿不定主意时一律判“可行” (保持旧行为): 只有“确实看到了那个类体但没有
    /// 这个成员”才是替换失败; 类模板根本不在注册表里 (模板模板形参占位等)
    /// 不是失败。
    fn signature_is_viable(&self, td: &TemplateDecl, args: &[MangleType]) -> bool {
        if !self.template_decl_args_are_materializable(td, args, 0) {
            return false;
        }
        let mut sig: Vec<&MangleType> = Vec::new();
        match &td.decl {
            CppDecl::FreeFn {
                ret,
                params,
                trailing_ret_type,
                ..
            } => {
                sig.push(ret);
                if let Some(ret) = trailing_ret_type {
                    sig.push(ret);
                }
                sig.extend(params.iter().map(|(_, t)| t));
            },
            CppDecl::MemberFn { ret, params, .. } | CppDecl::OperatorFn { ret, params, .. } => {
                sig.push(ret);
                sig.extend(params.iter().map(|(_, t)| t));
            },
            CppDecl::Ctor { params, .. } => {
                sig.extend(params.iter().map(|(_, t)| t));
            },
            // 类模板的嵌套名误用会在引用点报出来, 这里不剪候选
            _ => return true,
        }
        for default in td.defaults.iter().flatten() {
            sig.push(default);
        }
        for ty in sig {
            let substituted = substitute_type(ty, &td.param_names, args);
            if !self.dependent_names_exist(&substituted, 0)
                || !self.type_is_materializable(&substituted, 0)
            {
                return false;
            }
        }
        true
    }

    /// 类型树里出现的每个 `X<Args>::member` 都必须存在 (递归)。
    fn dependent_names_exist(&self, ty: &MangleType, depth: u32) -> bool {
        if depth >= MAX_FOLD_DEPTH {
            return true;
        }
        match ty {
            MangleType::TplMember { name, args, tail } => {
                // D212: 链的**第一**链接按既有口径查 (头实例里有没有这个名字);
                // 中间链接的存在性不在这里猜 —— 它由唯一真源
                // [`Self::resolve_type_chain`] 在解析时逐链接下钻类体来保证,
                // 钻不动就是硬诊断 (绝不静默当成存在)。
                let ok = tail
                    .first()
                    .map(|l| self.class_member_exists(name, args, &l.name, depth))
                    .unwrap_or(false);
                if !ok && std::env::var("DCC_TPL_DEBUG").is_ok() {
                    eprintln!(
                        "[tpl] sfi-missing {}<{}>::{}",
                        name,
                        args.iter().map(type_key).collect::<Vec<_>>().join(","),
                        tail.first().map(|l| l.name.as_str()).unwrap_or("?")
                    );
                }
                ok
                    && tail.iter().all(|l| {
                        l.args
                            .iter()
                            .all(|a| self.dependent_names_exist(a, depth + 1))
                    })
                    && args
                        .iter()
                        .all(|a| self.dependent_names_exist(a, depth + 1))
            },
            MangleType::Template { args, .. } => args
                .iter()
                .all(|a| self.dependent_names_exist(a, depth + 1)),
            MangleType::NtExpr(_, operands) => operands
                .iter()
                .all(|a| self.dependent_names_exist(a, depth + 1)),
            MangleType::Pointer { to: t, .. }
            | MangleType::Reference { to: t, .. }
            // D311: 依赖名自检要下钻右值引用的所指, 否则 `T&&` 里的 `T` 看不见。
            | MangleType::RvalueReference { to: t, .. }
            | MangleType::Array(t, _)
            | MangleType::ArrayDyn(t, _) => self.dependent_names_exist(t, depth + 1),
            MangleType::VariadicPack(p) => {
                p.iter().all(|a| self.dependent_names_exist(a, depth + 1))
            },
            MangleType::Function { ret, params } => {
                self.dependent_names_exist(ret, depth + 1)
                    && params
                        .iter()
                        .all(|a| self.dependent_names_exist(a, depth + 1))
            },
            // D317: 顶层 cv 不改变「依赖名是否存在」。
            MangleType::Qualified { to, .. } => self.dependent_names_exist(to, depth + 1),
            _ => true,
        }
    }

    /// 函数模板实例的缓存 key: **必须带候选下标**.
    ///
    /// 同一名字的多个重载候选可能推出一字不差的实参表 (如
    /// `template<Small<T>> int tag(T)` 与 `template<> int tag(T)`, 两者都推
    /// 出 `T=int`), 只用 `name<args>` 做键会让第二个候选被第一个的缓存命中
    /// “冒充”, 重载选择结果错误 (g++ 交叉验证时发现).
    pub fn fn_inst_key(idx: usize, name: &str, args: &[MangleType]) -> String {
        format!("#{}:{}", idx, Self::key_for(name, args))
    }

    /// 查 `name<args>` 中**已实例化过**的首个候选下标 (供后面的
    /// 名字重写阶段反查, 它手上只有名字+实参, 没有推导时的候选信息).
    pub fn cached_fn_candidate(&self, name: &str, args: &[MangleType]) -> Option<usize> {
        self.candidates_named(name)
            .into_iter()
            .map(|(i, _)| i)
            .find(|i| {
                self.inst_cache
                    .contains_key(&Self::fn_inst_key(*i, name, args))
            })
    }

    /// 实例化产物的统一收尾: **参数包摊平** (见 `pack_expand` 模块).
    ///
    /// 失败时保留原树但记下原因 (`pack_expand_error`), 由调用端 (native 后端 /
    /// lower) 硬报错 —— 静默交出去就会在背深处变成莫名的符号错误.
    fn finish_inst(&mut self, inst: CppDecl, params: &[String], args: &[MangleType]) -> CppDecl {
        let (inst, err) = self.finish_inst_pure(inst, params, args);
        if let Some(msg) = err {
            if self.pack_expand_error.is_none() {
                self.pack_expand_error = Some(msg);
            }
        }
        inst
    }

    /// [`Self::finish_inst`] 的**只读**那一半: 同样的两步收尾, 但把摊平失败的原因
    /// 交回调用方而不是写进 `pack_expand_error`。
    ///
    /// D592: 按需算类体的那条路 (见 [`Self::plan_class_inst`]) 整条是 `&self`, 拿不到
    /// 那份「第一次失败」的记账权; 让它在只读侧算、由真正的实例化写账, 才不至于把
    /// `finish_inst` 复制成第二份口径。
    fn finish_inst_pure(
        &self,
        mut inst: CppDecl,
        params: &[String],
        args: &[MangleType],
    ) -> (CppDecl, Option<String>) {
        let err = crate::cpp::pack_expand::expand_packs_in(&mut inst, params, args).err();
        // D445: 类作用域成员别名的**限定名**在这一刻折掉 (见方法文档)。
        let (names, targets) = self.member_alias_bindings(&inst);
        if !names.is_empty() {
            inst = substitute_decl(&inst, &names, &targets, None);
        }
        (inst, err)
    }

    /// D445 [basic.lookup.qual]/1 + [dcl.typedef]/1: 实例体里以**本类成员别名**为头段的
    /// 限定名 (`typedef hash_table<T> map_t;` 之后的 `map_t::iterator`) 必须在单态化这一
    /// 步折掉 —— 别名既不是类也不是命名空间, 下游没有任何一处能解释一条以它为头段的链。
    /// 实测 `unknown class type: map_t::iterator`; GCC `gcc/mem-stats.h` 的
    /// `mem_map_t::iterator` (`typedef hash_table<mem_usage_hasher> mem_map_t;`) 一族
    /// 就是这一形, 它是 generator 语料里 `mem_alloc_description` 全线的首错。
    ///
    /// 表取自这枚实例**自己的类体** (成员/构造/析构实例回到 `inst_cache` 里那枚包围类),
    /// 因此不存在「按短名猜一个同名类」的第二套口径。代入复用既有的 `substitute_decl`
    /// 遍历: 它的 `Class` 臂同时认「整名是别名」与「限定名首段是别名」两形, 后者在目标
    /// 是类模板时给出规范链 `TplMember` —— 正是链解析唯一真源 `resolve_type_chain` 认得
    /// 的形态 (D114 / D212), 于是实例嵌套类的改名 (D301) 与基类链 (D442) 自动接续,
    /// 不必在任何地方再拼一次类名文本。
    fn member_alias_bindings(&self, inst: &CppDecl) -> (Vec<String>, Vec<MangleType>) {
        let body = match inst {
            CppDecl::Class(c) => Some(c.clone()),
            CppDecl::MemberFn { class, .. }
            | CppDecl::Ctor { class, .. }
            | CppDecl::Dtor { class, .. } => self.class_decl_by_name(class),
            CppDecl::OperatorFn {
                class: Some(class), ..
            } => self.class_decl_by_name(class),
            _ => None,
        };
        let Some(c) = body else {
            return (Vec::new(), Vec::new());
        };
        let mut names = Vec::new();
        let mut targets = Vec::new();
        for m in &c.members {
            if let CppDecl::Typedef { name, target, .. } = m {
                // 自指 (`typedef X X;` 前置形态) 折了不改变身份; 目标是**依赖名**时
                // 折过去只是把一种依赖写法换成另一种 —— 都留给既有路径, 不在这里猜。
                if type_mentions_name(target, std::slice::from_ref(name)) {
                    continue;
                }
                // D(opts-diagnostic): target 是复合类型 (函数指针) 时, 内层可能裸引用
                // 本类另一成员 typedef (`typedef void (*delete_value_fn)(value_type)`)。
                // 若原样交出, `delete_value` 成员被 substitute_decl 换成 `void(*)(Class("value_type"))`,
                // 裸 value_type 落到 sema 扁平全局表被同名 `const char*` 劫持。
                // 沿本类 typedef 链折到底 (只认本类成员名 + 环预算), 复合目标各子节点递归。
                names.push(name.clone());
                targets.push(self.follow_class_alias_chain(&c, target.clone()));
            }
        }
        (names, targets)
    }

    /// 按**类名** (实例名) 在实例缓存里取那枚类体: 成员函数的类作用域就是它。
    fn class_decl_by_name(&self, name: &str) -> Option<crate::cpp::parser::ClassDecl> {
        self.inst_cache.iter().find_map(|(_, d)| match d {
            CppDecl::Class(c) if c.name == name => Some(c.clone()),
            _ => None,
        })
    }

    /// M51: 实例化**指定候选**的函数模板 (重载集里的那个下标).
    /// 与 `instantiate_fn` 的区别: 不重新选候选, 保证调用点重写出的 C 名
    /// (`tplfn_c_name(name, idx, args)`) 与这里产出的符号一致.
    pub fn instantiate_fn_at(
        &mut self,
        idx: usize,
        name: &str,
        args: &[MangleType],
    ) -> Option<CppDecl> {
        let canon = self.canonical_name(name);
        let name = canon.as_str();
        let td = self.templates.get(idx)?.clone();
        if td.name != name || !self.template_decl_args_are_materializable(&td, args, 0) {
            return None;
        }
        let folded = self.fold_args(args);
        let args = folded.as_slice();
        let resolved = self.resolve_args(&td, args)?;
        if !self.signature_is_viable(&td, &resolved) {
            return None;
        }
        let key = Self::fn_inst_key(idx, name, &resolved);
        if let Some(cached) = self.inst_cache.get(&key) {
            return Some(cached.clone());
        }
        let primary_params = td.template_params.clone();
        let inst = instantiate_decl_with_template_params(
            &td.decl,
            &td.param_names,
            &resolved,
            None,
            &primary_params,
        );
        let inst = self.finish_inst(inst, &td.param_names, &resolved);
        self.inst_cache.insert(key.clone(), inst.clone());
        self.inst_order.push(key);
        Some(inst)
    }

    /// 对 `name` 的全部重载候选逐个做隐式实参推导, 返回首个成功的
    /// `(候选下标, 实参表)`.
    ///
    /// 这就是 SFINAE 的候选集语义: 某个候选推导失败 / `requires` 不满足 /
    /// 推导冲突, 都**静默**跳过 (不报硬错误), 只有全部候选都失败才返回 None.
    pub fn deduce_for_call(
        &self,
        name: &str,
        call_arg_tys: &[MangleType],
    ) -> Option<(usize, Vec<MangleType>)> {
        let found = self
            .call_candidates_named(name)
            .into_iter()
            .find_map(|(i, td)| {
                let r = self.deduce_args(td, call_arg_tys)?;
                // [temp.deduct]/8: 推导成功但签名里的依赖名代入后不存在 —— 替换
                // 失败, 该候选从候选集剔除 (下一个候选仍可能被选中)
                if !self.signature_is_viable(td, &r) {
                    return None;
                }
                Some((i, r))
            })?;
        Some(self.prefer_definition(name, found))
    }

    /// [`Self::deduce_for_call`] 的**精确名字**形态: 候选集按登记名逐字匹配,
    /// 不经 [`Self::canonical_name`] 的「短名唯一前缀」归一。
    ///
    /// 第 18 轮（续 32）: 脱糖出来的非限定调用 (`range-for` 的 `begin (__range)`)
    /// 必须走真正的 ADL —— 实参的关联命名空间里没有的名字不能被别处同名模板顶替。
    /// 而归一化的启发式在「全 TU 只有一枚 `other::begin`」时会把裸名 `begin`
    /// 归到 `other::begin`, 那不是 ADL 该给的结果 (实测非关联命名空间里的同名模板
    /// 会被误收)。源级调用仍走归一 (那是既有的未限定查找口径), 只有这一座是严格形态。
    fn deduce_for_call_exact(
        &self,
        name: &str,
        call_arg_tys: &[MangleType],
    ) -> Option<(usize, Vec<MangleType>)> {
        let found = self
            .call_candidates_named_exact(name)
            .into_iter()
            .find_map(|(i, td)| {
                let r = self.deduce_args(td, call_arg_tys)?;
                if !self.signature_is_viable(td, &r) {
                    return None;
                }
                Some((i, r))
            })?;
        Some(self.prefer_definition(name, found))
    }

    /// D253: 同一个成员函数模板会以两种书写形态并存于表里 (类内 `FreeFn` 形状的声明 +
    /// 类外 `MemberFn` 形状的定义), 顺序命中会挑中**只有声明**的那条, 于是实例
    /// 「有引用无定义」。[temp.decls]/1.2 + [over.load] + [basic.def.odr]: 名字与函数类型
    /// 相同、只有参数名/书写形态不同的两条声明是同一个实体, 定义才是可实例化形态
    /// ⇒ 在同类型候选里优先取**有体**的那一条, 并对它重新推导 (参数名可能不同, 不复用
    /// 声明那条的实参表)。只改选择, **不删表项**: 重载集里「只给声明」的同名候选
    /// 必须继续参与决议 (上一轮把合并做进 `fingerprint` 因此误删了别的候选,
    /// 实测把 `heap::reserve` 与 `wi::neg_p` 一并抹掉, 已回滚)。
    fn prefer_definition(
        &self,
        name: &str,
        found: (usize, Vec<MangleType>),
    ) -> (usize, Vec<MangleType>) {
        if !decl_body_is_decl_only(&self.templates[found.0].decl) {
            return found;
        }
        let fp = self.templates[found.0].type_fingerprint();
        let alt = self
            .call_candidates_named(name)
            .into_iter()
            .find(|(j, td)| {
                *j != found.0 && td.type_fingerprint() == fp && !decl_body_is_decl_only(&td.decl)
            })
            .map(|(j, _)| j);
        match alt {
            Some(j) => {
                if std::env::var("DCC_TPL_DEBUG").is_ok() {
                    eprintln!(
                        "[tpl] prefer-def {} decl-only#{} -> definition#{}",
                        name, found.0, j
                    );
                }
                // 实参表**沿用已推导成功的那一份**: 两条候选是同一个实体
                // (`type_fingerprint` 相等), 推出来的是**模板实参**而不是函数形参,
                // 与命中哪一条书写无关; 对定义那条重新推导只会因书写形态差异而平白失败
                // (实测如此)。
                (j, found.1)
            },
            None => found,
        }
    }

    /// D426: 成员模板调用的候选选择 —— 与 [`Self::deduce_for_operator_call`] 同一座
    /// [temp.func.order] 偏序: 成员模板的重载集与运算符模板的重载集是同一个问题
    /// (`f (T)` 与 `f (T *)` 同时可行时, 首个可行会选错 —— 实测静默错值)。
    /// 偏序之后仍要过 D253 的「同指纹优先有体」纪律 (类内声明 + 类外定义两形)。
    pub fn deduce_for_member_call(
        &self,
        name: &str,
        call_arg_tys: &[MangleType],
    ) -> Option<(usize, Vec<MangleType>)> {
        let found = self.deduce_for_operator_call(name, call_arg_tys)?;
        Some(self.prefer_definition(name, found))
    }

    /// D618 [temp.arg.explicit]/1: 成员模板调用点**已给定**显式实参时, 候选选择
    /// 不再是推导 —— `normalize_args_for_call` 直接按给定实参补默认值并核
    /// `requires` / 签名可行性, **同时**用调用实参类型过 [over.match.viable]/1
    /// (D279 的同一道闸: 只用模板层面的可行性选, 同名重载里形参不同的一支会被
    /// 选中), 再走 D253 的「同指纹优先有体」。`arg_tys` 里 `None` = 该位推不出
    /// 调用实参类型, 不参与否决 —— 与自由模板那条路同一口径。
    ///
    /// [temp.arg.explicit]/3 的另一半: 实参表**短于**模板形参表时, 省略的尾部必须是
    /// 能从调用实参推导的那几枚 (`s.conv<int> (3, 4)`)。两条口径的先后与自由函数那条路
    /// 同规 (`D222`: 全元数与省略尾部互不抢先), 且都要过上面那道闸。
    pub fn normalize_args_for_member_call(
        &self,
        name: &str,
        explicit: &[MangleType],
        arg_tys: &[Option<MangleType>],
        deduce_arg_tys: &[Option<MangleType>],
    ) -> Option<(usize, Vec<MangleType>)> {
        let found = match self.normalize_args_for_call(name, explicit, arg_tys, deduce_arg_tys) {
            // D1060 的「显式前缀 + 尾部空包」改道已并入 [`Self::normalize_args_for_call`],
            // 成员与自由函数共用同一座; 这里不再写第二份。
            Some(f) => f,
            None => {
                // 前缀形要求每一位调用实参的类型都推得出 —— 推不出就退成「按给定实参问」
                // 那一形的失败, 不许在信息不全时猜尾部 (`D222` 同一口径)。
                // D(is-a): 这一段是**推导**（`deduce_args_with_prefix`），必须用
                // 「类型 + 值类别 / 顶层 cv」那一份实参类型。可行性口径的 `arg_tys`
                // 丢掉被指对象的 const，`s.test<U> (p)` 于是把 U 推成 `rtx_def`、
                // 特化形参成 `rtx_def *`，绑不上 `const rtx_def *`。
                let mut known: Vec<MangleType> = Vec::with_capacity(deduce_arg_tys.len());
                for t in deduce_arg_tys {
                    known.push(t.clone()?);
                }
                self.normalize_args_partial(name, explicit, &known)?
            },
        };
        Some(self.prefer_definition(name, found))
    }

    /// D374 [temp.func.order]: 运算符调用点的候选选择做**函数类型偏序**。
    ///
    /// 非成员运算符模板按短名登记 (`operator*`), 于是不同命名空间/不同特化度的
    /// 重载落进同一个候选集。典型现场 (`gcc/poly-int.h:1018` 与
    /// `gcc/wide-int.h:3839` 的宏展开):
    /// - `operator* (const poly_int<N, Ca> &, const Cb &)`
    /// - `operator* (const T1 &, const T2 &)` (体里 `wi::mul (x, y)`)
    ///
    /// `poly_uint16 * 8` 在 g++ 里由前者胜出; 按登记顺序取首个可行会选后者, 其实
    /// 例的返回类型 `binary_traits<poly_int<1,ushort>, int>::operator_result`
    /// 不存在 (默认实参 `int_traits<poly_int>::precision_type` 替换失败), 下游只能
    /// 硬诊断 `cannot resolve qualified type-id ...` (gencheck.cc)。
    ///
    /// 判据是 [temp.func.order]/2-3: 以 B 的形参表为实参 (B 的形参名在这里当
    /// **唯一类型**), 若 A 的形参模式能完整匹配它, 则 A **至少**与 B 一样特化;
    /// 只有单向成立时取更特化者。不可比 (含形参包 / 元数不同 / 双方都匹配) 时
    /// 保留原顺序 —— 绝不猜, 与 `deduce_for_call` 的既有选择一致。
    pub fn deduce_for_operator_call(
        &self,
        name: &str,
        call_arg_tys: &[MangleType],
    ) -> Option<(usize, Vec<MangleType>)> {
        let viable: Vec<(usize, Vec<MangleType>)> = self
            .call_candidates_named(name)
            .into_iter()
            .filter_map(|(i, td)| {
                let r = match self.deduce_args(td, call_arg_tys) {
                    Some(r) => r,
                    None => {
                        if std::env::var("DCC_TPL_DEBUG").is_ok() {
                            eprintln!(
                                "[tpl] op-reject #{i}({}) deduce-fail params={:?} names={:?}",
                                td.name,
                                fn_template_param_types(td),
                                td.param_names
                            );
                        }
                        return None;
                    },
                };
                if !self.signature_is_viable(td, &r) {
                    if std::env::var("DCC_TPL_DEBUG").is_ok() {
                        eprintln!(
                            "[tpl] op-reject #{i}({}) sfi params={:?} args=[{}]",
                            td.name,
                            fn_template_param_types(td),
                            r.iter().map(type_key).collect::<Vec<_>>().join(",")
                        );
                    }
                    return None;
                }
                Some((i, r))
            })
            .collect();
        let first = viable.first().cloned()?;
        if std::env::var("DCC_TPL_DEBUG").is_ok() {
            let dbg: Vec<String> = viable
                .iter()
                .map(|(i, r)| {
                    format!(
                        "#{i}({})=[{}]",
                        self.templates[*i].name,
                        r.iter().map(type_key).collect::<Vec<_>>().join(",")
                    )
                })
                .collect();
            eprintln!(
                "[tpl] op-cands {name} viable=[{}] specialize(302,244)={:?} specialize(244,302)={:?}",
                dbg.join(", "),
                if viable.iter().any(|(i, _)| *i == 302) && viable.iter().any(|(i, _)| *i == 244) {
                    Some(self.template_more_specialized(302, 244))
                } else { None },
                if viable.iter().any(|(i, _)| *i == 302) && viable.iter().any(|(i, _)| *i == 244) {
                    Some(self.template_more_specialized(244, 302))
                } else { None },
            );
        }
        // 被其他**每个**可行候选都不更特化: 它就是偏序的胜者。没有这样一个候选
        // (两两不可比) 时退回首个可行, 保持旧行为。
        for (i, r) in &viable {
            if viable
                .iter()
                .all(|(j, _)| i == j || self.template_more_specialized(*i, *j))
            {
                return Some((*i, r.clone()));
            }
        }
        Some(first)
    }

    /// [temp.func.order] 的单项判据: `a` 是否比 `b` **更特化**。
    ///
    /// 形参个数不同 (含包/默认) 时不作判断 —— 那种情况下的偏序还要叠加实参表
    /// 对应关系, 交给调用顺序兜底, 免得在没把握时改变既有选择。
    fn template_more_specialized(&self, a: usize, b: usize) -> bool {
        let a_spec = self.templates[a].explicit_spec_args.is_some();
        let b_spec = self.templates[b].explicit_spec_args.is_some();
        if a_spec != b_spec {
            return a_spec;
        }
        let (Some(pa), Some(pb)) = (
            fn_template_param_types(&self.templates[a]),
            fn_template_param_types(&self.templates[b]),
        ) else {
            return false;
        };
        if pa.len() != pb.len()
            || pa
                .iter()
                .chain(pb.iter())
                .any(|t| matches!(t, MangleType::VariadicPack(_)))
        {
            return false;
        }
        let names_a = &self.templates[a].param_names;
        let names_b = &self.templates[b].param_names;
        // [temp.deduct.partial]/8: **实参侧**模板的类型才算「至少一样特化」。
        // 以 `a` 的形参表作实参去推 `b` 的形参成功 ⇔ `a` 至少与 `b` 一样特化;
        // 只有单向成立时取更特化的一方。
        patterns_accept(&pb, &pa, names_b) && !patterns_accept(&pa, &pb, names_a)
    }

    /// D113/D2xx: 主模板第 `slot` 个形参的**默认实参**, 按本次已定型的更早实参代入
    /// 之后返回 (`resolve_args` / 特化匹配 / 实例 key 三条路径的同一真源)。
    ///
    /// 为什么要代入: [temp.param] 允许默认实参引用**更早的形参** —— GCC
    /// `gcc/wide-int.h` 一族就写成 `template <bool SE, bool HDP = SE> ...`。直接把
    /// `td.defaults[slot]` 原样塞进实参表会让实例 key 里留下**未代入的形参名**
    /// (`S<false, SE>`), 于是「写了默认」与「省略默认」两个使用点既不是同一个特化、
    /// 也不是同一个类型身份 —— 静默错值。代不进 (默认式里还引用本模板**尚未绑定**的
    /// 形参) 时返回 `None`, 由调用方维持既有「凑不齐形参 -> deduction 失败」的干净
    /// 硬错, 绝不伪造一个值。
    fn default_at(
        &self,
        td: &TemplateDecl,
        slot: usize,
        bound: &[MangleType],
        depth: u32,
    ) -> Option<MangleType> {
        let raw = match td.defaults.get(slot).cloned().flatten() {
            Some(r) => r,
            None => {
                // 默认实参可以只写在**前置声明**上 ([temp.param]: 声明或定义一处
                // 即可)。`register` 时若前置声明尚未到达, D106 的并回就落空了 ——
                // 这里按同一真源 (`fwd_class_templates`) 补一次。
                let mut td2 = td.clone();
                self.apply_fwd_defaults(&mut td2);
                let Some(raw2) = td2.defaults.get(slot).cloned().flatten() else {
                    if ntf_trace_on() {
                        eprintln!(
                            "[ntf] default_at {} slot={} -> NO DEFAULT (decl {:?} + fwd 都缺)",
                            td.name, slot, td.param_names
                        );
                    }
                    return None;
                };
                raw2
            },
        };
        if depth >= MAX_FOLD_DEPTH {
            return None;
        }
        let sub = substitute_type(&raw, &td.param_names, bound);
        // 代入后仍引用本模板**未绑定**的形参 -> 这份默认在当前语境求不出来。
        if mentions_params(&sub, &td.param_names[slot.min(td.param_names.len())..], 0) {
            if ntf_trace_on() {
                eprintln!(
                    "[ntf] default_at {} slot={} raw={} sub={} -> STILL MENTIONS PARAMS",
                    td.name,
                    slot,
                    type_key(&raw),
                    type_key(&sub)
                );
            }
            return None;
        }
        let folded = self.fold_arg(&sub, depth);
        if ntf_trace_on() {
            eprintln!(
                "[ntf] default_at {} slot={} bound=[{}] raw={} sub={} -> folded={} {}",
                td.name,
                slot,
                bound.iter().map(type_key).collect::<Vec<_>>().join(","),
                type_key(&raw),
                type_key(&sub),
                type_key(&folded),
                if folded == sub { "(UNCHANGED)" } else { "(FOLDED)" },
            );
        }
        Some(folded)
    }

    /// D2xx: 把一个 **template-id 的实参表**补齐到主模板声明的完整元数。
    ///
    /// [temp.arg]/9: 省略的尾部实参在使用点就代入其默认。这是「同一个类」的
    /// **类型身份**问题, 不只是书写便利: 偏特化的模式按完整元数书写
    /// (`gcc/wide-int.h:1106` 的 `struct int_traits <wide_int_ref_storage <SE, HDP> >`
    /// 是两段, 而 `:353` 的使用点 `wide_int_ref_storage <false>` 只有一段),
    /// 不补齐就**段数不符 -> 偏特化永不匹配**, 于是取值退到主模板外壳
    /// (`int_traits` 在 `:427` 只有前置声明) —— 表现为
    /// `base class '..._wide_int_ref_storage_n0' not found` (实测 generator 24/26)
    /// 与 `undeclared tpl static access` 两条**同一缺陷**的不同报错。
    ///
    /// 保守护栏 (绝不误伤既有行为): 主模板不存在 / 含变参包形参 (按形参下标补默认
    /// 会失准, 交回 `resolve_args` 的包感知路径) / 实参已满元 / 省略段并非全部带默认
    /// 值 —— 任一命中即原样返回。
    ///
    /// D208: 「主模板不存在」这一条以前把**只有前置声明的主模板**也一并挡掉了 ——
    /// D101 的自指占位分支 (`gcc/poly-int.h:65` 的
    /// `template<typename T, wi::precision_type = wi::int_traits<T>::precision_type>
    /// struct poly_coeff_traits;`) 从不 `register`, 于是 `find` 为空、元数永不归一、
    /// 偏特化永不匹配 (实测 t28a/t28d/t27h)。现在改从**同一真源**
    /// [`FwdClassTemplate`] 合成签名 (见 [`Self::primary_sig_from_fwd`]), 补齐规则
    /// 与已注册主模板逐字同一条 (`default_at`)。
    fn fill_template_id(&self, name: &str, args: &[MangleType], depth: u32) -> Vec<MangleType> {
        match self.find(name) {
            Some(td) => self.fill_slots(td, name, args, depth),
            None => match self.primary_sig_from_fwd(name) {
                Some(td) => self.fill_slots(&td, name, args, depth),
                None => args.to_vec(),
            },
        }
    }

    /// [`Self::fill_template_id`] 的实体 (签名来源可以是已注册主模板, 也可以是
    /// D208 从前置声明合成的那一份 —— 两条来源必须走**同一段**补齐代码, 否则
    /// 「省略默认」与「写全默认」两个使用点会算出不同的实参表)。
    fn fill_slots(
        &self,
        td: &TemplateDecl,
        name: &str,
        args: &[MangleType],
        depth: u32,
    ) -> Vec<MangleType> {
        if td.is_variadic_param.iter().any(|&p| p) {
            return args.to_vec();
        }
        let n = td.param_names.len();
        if args.len() >= n {
            return args.to_vec();
        }
        let mut out = args.to_vec();
        for i in args.len()..n {
            match self.default_at(td, i, &out, depth) {
                Some(d) => out.push(d),
                // 省略段里有一个凑不出默认: 不是合法实例化, 原样交回下游既有逻辑
                // (主模板 `resolve_args` 会据此判 None -> 干净硬错)。
                None => {
                    if ntf_trace_on() {
                        eprintln!(
                            "[ntf] fill_template_id {} written=[{}] (arity {}) -> ABORT at slot {}, 原样交回 {}",
                            name,
                            args.iter().map(type_key).collect::<Vec<_>>().join(","),
                            n,
                            i,
                            args.iter().map(type_key).collect::<Vec<_>>().join(","),
                        );
                    }
                    return args.to_vec();
                },
            }
        }
        if ntf_trace_on() && out.len() != args.len() {
            eprintln!(
                "[ntf] fill_template_id {} written=[{}] -> normalized=[{}]",
                name,
                args.iter().map(type_key).collect::<Vec<_>>().join(","),
                out.iter().map(type_key).collect::<Vec<_>>().join(","),
            );
        }
        out
    }

    /// D208: 从**只有前置声明的主模板** (`fwd_class_templates`, D101) 合成一份
    /// 与 `register` 同形状的 [`TemplateDecl`] 签名, 只用于「按完整元数补齐省略的
    /// 默认实参」这一件事。
    ///
    /// 为什么必须有它: `poly_coeff_traits` / `pct` 这类主模板在 GCC 里**只有前置
    /// 声明** (`gcc/poly-int.h:65`), 体全在偏特化里; D101 自指占位分支从不
    /// `register`, 于是 `find` 为空。补齐因此整段跳过, 使用点停在书写元数 1,
    /// 而模式按完整元数 2 书写 -> 段数不符 -> 偏特化永不匹配 -> 类体找不到 ->
    /// `undeclared tpl static access` (t28a/t28d) 或**未初始化槽位的随机退出码**
    /// (t27h/t27h2, 实测 248/56/8/88/216, 全是 8 的倍数 = 读到了栈上的指针)。
    ///
    /// 只在**证得出位置**时合成, 任一不成立即 `None` (交回既有「凑不齐 -> 硬错」):
    /// - 含参数包 (`total == usize::MAX`): 按下标补默认会失准;
    /// - 同裸名跨命名空间歧义 (`prefixes.len() > 1`, D101/D204 同一判据);
    /// - 默认段不在尾部 (`required + defaults.len() != total`): `note` 按声明序
    ///   `filter_map`, 故「前 `required` 段无默认 + 后 `defaults.len()` 段有默认」
    ///   这条位置推断**当且仅当**两数相加等于元数时才是精确的;
    /// - 无默认段 (`required == total`): 少实参本来就是非法实例化, 不该在这里放行。
    ///
    /// 形参名: 声明自带完整形参名表时 (`FwdClassTemplate::param_names`) 逐位照用,
    /// `required` 有几段都不影响 —— 默认式的代入与「位」无关, 只与名字有关。只有
    /// 名字表缺失的老条目才退回推断: 有默认那几段的名字 `note` 已记下, 无默认的
    /// 前 `required` 段只能从默认式里出现的形参名反推 (真源是 D204 的
    /// `formal_param_names`); 且仅当 `required == 1` 且默认式里**至多**提到一个
    /// 这样的名字时才钉位 (提到 0 个说明默认式不依赖更早形参, 代入就是空操作)。
    /// 猜不出就 `None`: 猜错槽位会把 `int_traits<U>` 顶替 `int_traits<T>`, 那是
    /// 静默错值, 比硬错坏得多。
    fn primary_sig_from_fwd(&self, name: &str) -> Option<TemplateDecl> {
        let canon = self.canonical_name(name);
        let fwd = self.fwd_class_templates.get(short_name(&canon))?;
        if fwd.total == usize::MAX || fwd.prefixes.len() > 1 {
            return None;
        }
        let n = fwd.total;
        if n == 0 || fwd.defaults.is_empty() || fwd.required + fwd.defaults.len() != n {
            return None;
        }
        // 占位名用 `?`: 它不可能是合法 C++ 标识符, 因而既不会被 `substitute_type`
        // 命中, 也不会让 `mentions_params` 的「还有未绑定形参」判据误判成可代入。
        // 声明上记过完整形参名时直接用它们 —— 默认式的代入只有在这一份名字表下才
        // 成立 (见 [`FwdClassTemplate::param_names`]); 只有老条目 (名字表缺失) 才走
        // 下面的单名推断。
        let exact_names = fwd.param_names.len() == n;
        let mut param_names: Vec<String> = if exact_names {
            fwd.param_names
                .iter()
                .map(|s| if s.is_empty() { "?".to_string() } else { s.clone() })
                .collect()
        } else {
            vec!["?".to_string(); n]
        };
        let mut defaults: Vec<Option<MangleType>> = vec![None; n];
        for (j, (dn, d)) in fwd.defaults.iter().enumerate() {
            let slot = fwd.required + j;
            if slot >= n {
                return None;
            }
            param_names[slot] = dn.clone();
            defaults[slot] = Some(d.clone());
        }
        if exact_names {
            // 名字表已给出每一段的位置, 无需从默认式反推。
        } else if fwd.required == 1 {
            let mut mentioned: Vec<String> = Vec::new();
            for (_, d) in fwd.defaults.iter() {
                for cand in self.formal_param_names.iter() {
                    if cand.is_empty() || param_names.contains(cand) || mentioned.contains(cand) {
                        continue;
                    }
                    if mentions_params(d, std::slice::from_ref(cand), 0) {
                        mentioned.push(cand.clone());
                    }
                }
            }
            if mentioned.len() > 1 {
                return None;
            }
            if let Some(first) = mentioned.into_iter().next() {
                param_names[0] = first;
            }
        } else if fwd.required > 1 {
            return None;
        }
        if ntf_trace_on() {
            eprintln!(
                "[ntf] primary_sig_from_fwd {} 合成签名 params=[{}] defaults=[{}] (required={} total={})",
                canon,
                param_names.join(","),
                defaults
                    .iter()
                    .map(|d| d.as_ref().map(type_key).unwrap_or_else(|| "-".to_string()))
                    .collect::<Vec<_>>()
                    .join(","),
                fwd.required,
                fwd.total
            );
        }
        Some(TemplateDecl {
            name: canon,
            param_names,
            defaults,
            requires: None,
            decl: CppDecl::Empty,
            is_variadic_param: fwd.params.iter().map(|p| p.is_pack).collect(),
            template_params: fwd.params.clone(),
            fn_param_defaults: Vec::new(),
            anchor: usize::MAX,
            explicit_spec_args: None,
            deduction_params: None,
        })
    }

    /// D113: 顶层实参表的补齐入口 (实参表本身不是一个 template-id 节点, 故由
    /// `instantiate_class` 显式调用; 嵌套位置由 `fold_arg` 的 `Template` 臂在**同一
    /// 道折叠**里顺手补齐, 见 [`Self::fill_template_id`] 的文档)。
    fn fill_default_args_for_matching(&self, name: &str, args: &[MangleType]) -> Vec<MangleType> {
        self.fill_template_id(name, args, 0)
    }

    /// D203: **归一化一个 template-id 的实参表**的公开唯一入口: 折叠依赖常量子式
    /// (顺带把嵌套 template-id 补齐到完整元数) + 补齐本层省略的默认实参。
    ///
    /// 为什么要公开: 「模板名 + 实参 → 那个类实体」在 dcc 里有多条查询路径 (实例化 /
    /// 实例缓存 key / 实例类名 / AST 类型替换 / 常量查找), 而 C++ 的身份判据是**补齐
    /// 默认之后**的实参表 ([temp.arg]/9 与 [temp.type]/1: `S<false>` 与 `S<false,true>`
    /// 是同一个特化、同一个类型)。哪一条路径漏了补齐, 同一个类就得到两个实体名 ——
    /// 省略式查不到类体 (`member not found`), 或者更坏: 两份布局各算一遍的静默错值。
    /// 所有「用实参表算名字/键」的调用点都从这一处进。
    pub fn normalize_template_id(&self, name: &str, args: &[MangleType]) -> Vec<MangleType> {
        self.fill_default_args_for_matching(name, &self.fold_args(args))
    }

    /// 实例化模板类 - 优先匹配全特化 > 偏特化 > 主模板
    pub fn instantiate_class(&mut self, name: &str, args: &[MangleType]) -> Option<CppDecl> {
        // [temp.arg.nontype]: 实参表里的依赖常量子式先折成 `NonType` 再匹配特化
        let canon = self.canonical_name(name);
        let name = canon.as_str();
        if !self.template_args_are_materializable(name, args) {
            return None;
        }
        let folded = self.fold_args(args);
        let wrote: Vec<String> = args.iter().map(type_key).collect();
        let args = folded.as_slice();
        // D113: 特化匹配 / key 计算之前先补齐默认模板实参, 使 `vec<int>` 与
        // `vec<int, va_heap, vl_ptr>` 走同一条 (偏特化优先) 匹配路径、同一个 key。
        let filled = self.fill_default_args_for_matching(name, args);
        let args = filled.as_slice();
        if ntf_trace_on() {
            let td = self.find(name);
            eprintln!(
                "[ntf] instantiate_class {} wrote=[{}] folded=[{}] filled=[{}] primary_defaults=[{}]",
                name,
                wrote.join(","),
                folded.iter().map(type_key).collect::<Vec<_>>().join(","),
                args.iter().map(type_key).collect::<Vec<_>>().join(","),
                td.map(|t| t
                    .defaults
                    .iter()
                    .map(|d| d.as_ref().map(type_key).unwrap_or_else(|| "-".to_string()))
                    .collect::<Vec<_>>()
                    .join(","))
                    .unwrap_or_else(|| "<no primary>".to_string()),
            );
        }
        // D592: 三臂的**决定**收进同一座纯函数 (见 [`Self::plan_class_inst`]) ——
        // 限定链的按需解析 (`Self::instance_class_of`) 要用同一个决定却没有 `&mut`
        // 可用, 决定各留一份就会长期漂移。这里只保留会改注册表的那一半
        // (记账 / 缓存 / 顺序), 次序与修前三臂逐字一致。
        let plan = self.plan_class_inst(name, args, &self.inst_cache)?;
        if plan.from_cache {
            return Some(plan.inst);
        }
        if let Some(msg) = plan.pack_expand_error {
            if self.pack_expand_error.is_none() {
                self.pack_expand_error = Some(msg);
            }
        }
        if let Some(inst_name) = &plan.inst_name {
            // D198: 实例身份记的是 (主模板注册名, 该臂最终实参表) —— 三臂共用
            // `plan.resolved` 这一份, 嵌套模式反推出的实参与实例名才不会分家。
            self.note_instance_identity(inst_name, name, &plan.resolved);
        }
        if let CppDecl::Class(c) = &plan.inst {
            // D451: 摊平后的嵌套实例名正是在这一趟铸的 ⇒ 账也记在这一趟。
            self.note_nested_entities(c);
        }
        if let (Some(inst_name), Some(params)) = (&plan.inst_name, &plan.dep_params) {
            // D440: 依赖判定上界 = 生成这枚实例的那份形参名表 (见 `instance_dep_params`)。
            self.instance_dep_params
                .insert(inst_name.clone(), params.iter().cloned().collect());
        }
        self.inst_cache.insert(plan.key.clone(), plan.inst.clone());
        self.inst_order.push(plan.key);
        Some(plan.inst)
    }

    /// D592: 一条 template-id 的**实例化决定** —— 全特化 > 偏特化 > 主模板三臂的
    /// 纯函数那一半 (不记账、不写缓存)。
    ///
    /// 为什么必须有这一份: 限定链的唯一真源 [`Self::resolve_type_chain`] 只在
    /// **已实例化**的类体里找别名 ([`Self::instance_class_of`]), 而那条路整条都是
    /// `&self` —— 缓存没命中就只能交回 `None`。偏偏 `instantiate_class` 需要那条链的
    /// 地方就在**折叠实参表**这一步, 而它发生在任何实例被建起来之前。实测
    /// `is_same<typename tr_typedef<int>::val, int>`: 折叠时 `tr_typedef<int>` 还没建,
    /// 链折不动 ⇒ 两个实参是两个键 ⇒ 偏特 `is_same<A,A>` 选不中 ⇒ 静默交 `0`
    /// (`D592`)。[temp.inst]/7 说的正是「确定实参类型需要时才实例化」, 所以按需把
    /// 类体算出来是标准要求的动作, 与 `D499` 警告的「不看需求就预交引用点」不同题。
    ///
    /// 决定只有这一处: `instantiate_class` 与按需路径共用同一份匹配规则, 不会出现
    /// 第二套「特化怎么选」的口径。`cache` 只为 `instantiate_class` 保留既有的
    /// 「已建好就直接取」快路 (少算一遍体), 按需路径交 `&self.inst_cache` 同一份。
    fn plan_class_inst(
        &self,
        name: &str,
        args: &[MangleType],
        cache: &std::collections::HashMap<String, CppDecl>,
    ) -> Option<InstPlan> {
        // First try full specialization (exact match)
        if let Some(full) = self.find_full_spec(name, args) {
            if ntf_trace_on() {
                eprintln!(
                    "[ntf]   -> FULL SPEC (specific_args=[{}])",
                    full.specific_args
                        .iter()
                        .map(type_key)
                        .collect::<Vec<_>>()
                        .join(",")
                );
            }
            // 全特化体已具体, 无需代入形参; 但实例名仍按主模板路径的
            // `instantiated_class_name` 生成 —— 同一个 `X<int>` 在程序里只能
            // 有一个类实体, 用与主模板实例化相同的命名才不会和
            // `instance_class_name` / 引用点的名字漂移.
            let key = Self::key_for(name, args);
            if let Some(cached) = cache.get(&key) {
                return Some(InstPlan::cached(key, cached.clone(), args));
            }
            let inst = self.full_class_to_decl(&full.class, &instantiated_class_name(name, args));
            let inst_name = match &inst {
                CppDecl::Class(c) => Some(c.name.clone()),
                _ => None,
            };
            return Some(InstPlan {
                key,
                resolved: args.to_vec(),
                inst,
                inst_name,
                dep_params: None,
                pack_expand_error: None,
                from_cache: false,
            });
        }

        // Try partial specialization
        let picked_partial = self.pick_partial(name, args);
        if ntf_trace_on() {
            eprintln!(
                "[ntf] instantiate_class {} pick_partial={} (full={})",
                name,
                picked_partial.is_some(),
                self.find_full_spec(name, args).is_some()
            );
        }
        if let Some((decl, param_names, bound)) = picked_partial {
            if ntf_trace_on() {
                eprintln!(
                    "[ntf]   -> PARTIAL SPEC (bound=[{}])",
                    param_names
                        .iter()
                        .zip(bound.iter())
                        .map(|(n, t)| format!("{n}={}", type_key(t)))
                        .collect::<Vec<_>>()
                        .join(",")
                );
            }
            let key = Self::key_for(name, args);
            if let Some(cached) = cache.get(&key) {
                return Some(InstPlan::cached(key, cached.clone(), args));
            }
            let inst = instantiate_decl(&decl, &param_names, &bound, Some(name), args);
            let (inst, pack_expand_error) = self.finish_inst_pure(inst, &param_names, &bound);
            // D198: 偏特化实例的身份仍然是 (主模板, 主模板实参) —— [temp.class.spec]
            // 里特化实例的「被特化者」是主模板的那个特化, 不是偏特化自己的形参表;
            // 记下它才能让更外层的嵌套模式 (`traits<gw<T> >`) 继续 destructuring.
            let inst_name = match &inst {
                CppDecl::Class(c) => Some(c.name.clone()),
                _ => None,
            };
            return Some(InstPlan {
                key,
                resolved: args.to_vec(),
                inst,
                inst_name,
                dep_params: Some(param_names),
                pack_expand_error,
                from_cache: false,
            });
        }

        // Fallback to primary template
        let td = self.find(name).cloned()?;
        let resolved = self.resolve_args(&td, args)?;
        if ntf_trace_on() {
            eprintln!(
                "[ntf]   -> PRIMARY (resolved=[{}])  <== 未选中任何特化",
                resolved.iter().map(type_key).collect::<Vec<_>>().join(",")
            );
        }
        let key = Self::key_for(name, &resolved);
        if let Some(cached) = cache.get(&key) {
            return Some(InstPlan::cached(key, cached.clone(), &resolved));
        }
        // 使用模板模板参数增强的实例化
        let primary_params = &td.template_params;
        // 类实例化必须使用实例化后的名称 (如 __dcc_template_Box_int)。
        // D616: 注册名是「实例名::成员名」(实例体的成员模板, 键由
        // `register_instance_member_templates` 建) 时, 存储名是**所属实例的嵌套类**
        // —— 与类型侧链解析同一公式, 裸写与限定写才是同一枚实体; 否则按全局公式。
        let inst_name = match name.rsplit_once("::") {
            Some((owner, short))
                if is_instance_class_name(owner) && !short.is_empty() && !short.contains('<') =>
            {
                nested_template_instance_name(owner, short, &resolved)
            },
            _ => instantiated_class_name(name, &resolved),
        };
        if std::env::var("DCC_D196_DEBUG").is_ok() {
            if let CppDecl::Class(c) = &td.decl {
                eprintln!(
                    "[d196-src] {} members={}",
                    c.name,
                    c.members
                        .iter()
                        .map(|m| match m {
                            CppDecl::MemberVar { name, init, .. } => format!(
                                "{}:{:?}",
                                name,
                                init.as_ref()
                                    .map(|e| format!("{:?}", e))
                                    .unwrap_or_default()
                            ),
                            o => format!("{:?}", o),
                        })
                        .collect::<Vec<_>>()
                        .join(",")
                );
            }
        }
        let inst = instantiate_decl_with_template_params(
            &td.decl,
            &td.param_names,
            &resolved,
            Some(&inst_name),
            primary_params,
        );
        let (inst, pack_expand_error) = self.finish_inst_pure(inst, &td.param_names, &resolved);
        Some(InstPlan {
            key,
            resolved,
            inst,
            // D198: 主模板实例的身份 = (主模板注册名, 补全/折叠后的实参表), 与上面
            // `key_for(name, &resolved)` 和 `instantiated_class_name(name, &resolved)`
            // 用的是同一份 `resolved` —— 三个键必须同源, 否则嵌套模式反推出的实参与
            // 实例名对不上 (静默错值).
            inst_name: Some(inst_name),
            dep_params: Some(td.param_names.clone()),
            pack_expand_error,
            from_cache: false,
        })
    }

    /// D595: 把模式里那些**具名常量**段 (`wi::VAR_PRECISION` / 裸名 `VAR_PRECISION`) 归一成
    /// [`PatternArg::Const`] —— 与实参侧 [`Self::fold_arg`] 的 `Class` 臂同一口径。
    ///
    /// 为什么必须两侧同归一: [temp.arg.nontype] + [temp.type]/1 判的是「同一个特化」,
    /// 而一个具名常量代表的是它的**值**, 不是它的书写。修前实参侧折不出值 (外层作用域的
    /// 枚举量没人求值), 于是两侧都停在「一个名字」上, 按名字碰巧相等才匹配上
    /// (`match_pattern_arg` 的 D208/D375 那两条按书写名比的通道) —— 实测同一形把
    /// `namespace wi` 换成 `struct wi` 就红, 因为那份运气只在命名空间那一侧成立。
    /// 本站让实参先折成值, 模式就必须同样折成值, 否则一侧数一侧名, 连原本碰巧绿的
    /// 那一形也会翻红 (实测第一版正是如此) 。
    ///
    /// 姿态与既有折叠一致: **只改认得出的那一段**。是类型 (`int` / `Foo` / `ns::Bar`)、
    /// 表里没有、或作用域链上认不出 ⇒ 原样留着 `Concrete`, 于是按书写名比的旧通道一字
    /// 不动 (只增归一, 不收紧既有匹配)。
    fn resolve_pattern_consts(
        &self,
        texts: &[String],
        pats: &[PatternArg],
        scope_prefix: &str,
    ) -> Vec<PatternArg> {
        pats.iter()
            .enumerate()
            .map(|(i, pat)| {
                // 段数以 `pats` 为准 (它是 `parse_pattern_arg` 逐段产出的); 取不到对应
                // 文本的那一段没有可解析的书写, 原样留着。
                let Some(text) = texts.get(i).map(|t| t.as_str()) else {
                    return pat.clone();
                };
                match pat {
                    PatternArg::Concrete(_) => match self.pattern_const_value(text, scope_prefix) {
                        Some(v) => PatternArg::Const(v),
                        None => pat.clone(),
                    },
                    PatternArg::Spec { primary, args } => {
                        // 段内实参表同样可能有具名常量 (`gw<T, VAR_PRECISION>`)。取法与
                        // `parse_pattern_arg` 同一对函数 (find_pattern_angle +
                        // split_pattern_args), 不另拼第二份文本口径; 取不到文本就原样留着。
                        let norm = normalize_written_arg_text(text);
                        let t = if norm.is_empty() || norm.contains(' ') {
                            text.trim()
                        } else {
                            norm.as_str()
                        };
                        match find_pattern_angle(t)
                            .map(|(lt, gt)| split_pattern_args(&t[lt + 1..gt]))
                        {
                            Some(inner) if inner.len() == args.len() => PatternArg::Spec {
                                primary: primary.clone(),
                                args: self.resolve_pattern_consts(&inner, args, scope_prefix),
                            },
                            _ => pat.clone(),
                        }
                    },
                    other => other.clone(),
                }
            })
            .collect()
    }

    /// D595: 模式**一段文本**是不是一个具名常量。两条路按「书写是否自带作用域」分开:
    ///  * 写成限定名 (`wi::VAR_PRECISION`) → [`Self::qualified_const_value`] (只问那一级);
    ///  * 写成裸名 (`VAR_PRECISION`) → 沿**声明作用域链**由内向外问 [`Self::scope_const`]
    ///    ([basic.lookup.unqual]/1), 内层先命中; 全程认不出再退回
    ///    [`Self::resolve_bare_nttp_name`] (跨普通类唯一命中的那条既有口径)。
    /// 名字同时是一枚类型 (`int` / 某个类) 时一律不认 —— 那是类型实参, 不是常量。
    fn pattern_const_value(&self, text: &str, scope_prefix: &str) -> Option<i64> {
        let s = normalize_written_arg_text(text);
        let s = s.trim();
        if s.is_empty() || s.contains(' ') {
            return None;
        }
        if self
            .class_decl_of_type(&MangleType::Class(s.to_string()))
            .is_some()
            || self.type_aliases.contains_key(s)
            || self.member_typedefs.contains_key(s)
            || self.has_template_exact(s)
        {
            return None;
        }
        if s.contains("::") {
            return self.qualified_const_value(s);
        }
        // 声明作用域**自己**先问, 再走它的词法外层 ([basic.lookup.unqual]/1 从最内一层起)。
        // `scope_prefix` 是「这段模式书写所在的那一级」而不是它的外层: 只喂
        // `outer_chain_of_written` 会把最内那一格整个丢掉 —— 实测 gcc/wide-int.h 的
        // `binary_traits<T1, T2, VAR_PRECISION, VAR_PRECISION>` (书写在 `namespace wi` 里,
        // 枚举量也在 `wi` 里) 因此永远选不中偏特化, 链末的 `::result_type` 只能落回
        // 没有体的一级声明 (语料 17 枚 TU 的新榜首)。
        let mut chain = vec![scope_prefix.to_string()];
        chain.extend(outer_chain_of_written(scope_prefix));
        for scope in &chain {
            if let Some(v) = self.scope_const(scope, s) {
                return Some(v);
            }
        }
        self.resolve_bare_nttp_name(s)
    }

    /// 实例化模板函数 `name<args>`; 返回实例化后的 FreeFn 声明
    ///
    /// 同名重载模板逐个尝试 `resolve_args` (填充默认 + 求值 requires),
    /// 某个候选替换失败时不报错, 静默尝试下一个 (SFINAE 候选集语义).
    pub fn instantiate_fn(&mut self, name: &str, args: &[MangleType]) -> Option<CppDecl> {
        let canon = self.canonical_name(name);
        let name = canon.as_str();
        let candidates: Vec<usize> = self
            .call_candidates_named(name)
            .into_iter()
            .filter(|(_, td)| self.template_decl_args_are_materializable(td, args, 0))
            .map(|(idx, _)| idx)
            .collect();
        if candidates.is_empty() {
            return None;
        }
        let folded = self.fold_args(args);
        // 先选定能完成实参解析的那个候选 (及其解析后的实参)
        let mut chosen: Option<(usize, Vec<MangleType>)> = None;
        for &idx in &candidates {
            let td = &self.templates[idx];
            let resolved = self.resolve_args(td, &folded);
            if let Some(r) = resolved {
                if self.signature_is_viable(td, &r) {
                    chosen = Some((idx, r));
                    break;
                }
            }
        }
        let (idx, resolved) = chosen?;
        let key = Self::key_for(name, &resolved);
        if let Some(cached) = self.inst_cache.get(&key) {
            return Some(cached.clone());
        }
        // 使用模板模板参数增强的实例化
        let primary_params = self.templates[idx].template_params.clone();
        let tpl_params = self.templates[idx].param_names.clone();
        let inst = instantiate_decl_with_template_params(
            &self.templates[idx].decl,
            &self.templates[idx].param_names,
            &resolved,
            None,
            &primary_params,
        );
        let inst = self.finish_inst(inst, &tpl_params, &resolved);
        self.inst_cache.insert(key.clone(), inst.clone());
        self.inst_order.push(key);
        Some(inst)
    }

    /// D198: 记下 (实例名 → 主模板注册名, 具体实参表) 的身份.
    ///
    /// 首次记录者赢: 同一实例名只可能由同一 `(主模板, 实参)` 经
    /// `instantiated_class_name` 产生 (名字就是该函数的键控产物), 因此这里不存在
    /// 「两份不同语义抢一个键」的余地, 与 D197 修 `ArrayBound` 碰撞同一口径.
    fn note_instance_identity(&mut self, inst_name: &str, primary: &str, args: &[MangleType]) {
        self.instance_identity
            .entry(inst_name.to_string())
            .or_insert_with(|| (primary.to_string(), args.to_vec()));
    }

    /// D616: **链上实例** (限定链 `A<..>::B<..>` 的链尾, `{属主实例}_{短名}_{实参键}`)
    /// 的身份 —— 它不经过 `instantiate_class`, 但读取口 ([`Self::const_in_owner_chain`])
    /// 对它的类体一样要能回到词法作用域。主模板名取 `{属主实例}::短名` 这一份**登记形**
    /// (实例体成员模板的登记键就是这个形状), 再由 [`Self::const_scope_chain`] 沿身份
    /// 上行到属主的声明名 —— 不在本处另算一遍命名空间。
    pub fn note_chain_instance_identity(
        &mut self,
        inst_name: &str,
        owner_inst: &str,
        short: &str,
        args: &[MangleType],
    ) {
        let home = format!("{}::{}", owner_inst, short);
        // 直接写身份表, 不经 [`Self::note_instance_identity`]: `D592` 的形状件钉的是
        // 「三臂共用同一份 plan, 不各记一遍」, 链尾身份不是 plan 的产物 (实例名不是
        // `instantiated_class_name` 造的), 两条路共用一张表但入口不是一个。
        self.instance_identity
            .entry(inst_name.to_string())
            .or_insert_with(|| (home, args.to_vec()));
    }

    /// D451: 记下这枚实例类体里**每一层嵌套类**的摊平名由哪枚实例产出 (账目本身见
    /// [`TemplateRegistry::nested_entity_owner`])。
    ///
    /// 只在实例化产物上跑 (`instantiate_class` 三条分支各自的成功出口), 所以普通类与
    /// 模板源体根本不进这张表 —— 它们的嵌套类没有「由另一枚实例产出」这一问。
    /// D115 的防御支 (嵌套类与形参/外层同名 ⇒ 整条不改名) 自然落空: 那种成员留着源短名,
    /// 前缀形状不成立, 不污染本表。
    pub fn note_nested_entities(&mut self, class: &crate::cpp::parser::ClassDecl) {
        fn walk(reg: &mut TemplateRegistry, owner: &str, members: &[CppDecl]) {
            for m in members {
                if let CppDecl::Class(inner) = m {
                    // 只认 `nested_instance_name(owner, …)` 的形状: 前缀 + `_` + 非空尾段。
                    if inner.name.len() > owner.len() + 1 && inner.name.starts_with(owner) {
                        if let Some(short) = inner.name[owner.len()..].strip_prefix('_') {
                            if !short.is_empty() {
                                reg.nested_entity_owner
                                    .entry(inner.name.to_string())
                                    .or_insert_with(|| owner.to_string());
                            }
                        }
                    }
                    walk(reg, &inner.name, &inner.members);
                }
            }
        }
        walk(self, &class.name, &class.members);
    }

    /// D451: 这枚摊平名是哪枚实例的嵌套实体? (`None` = 不是嵌套实例名, 或从未被产出)
    pub fn nested_owner_of(&self, name: &str) -> Option<&str> {
        self.nested_entity_owner.get(name).map(|s| s.as_str())
    }

    /// D376: 实例类名 -> 其主模板**定义所在的外层命名空间**路径。
    ///
    /// 成员模板的登记键是 `{实例类名}::{成员}` (见 `register_instance_member_templates`),
    /// 前缀是单态化产物, 文本上已看不出命名空间; 而实例体里的未限定名必须按类模板
    /// 定义处的词法作用域查找。主模板规范名 (`wi::int_traits`) 是那件事的唯一真源,
    /// 去尾段即外层作用域 (`wi`; 若外层是类, 调用方按 `TplEnv::namespaces` 过滤)。
    pub fn instance_outer_ns(&self, inst: &str) -> Option<String> {
        let (primary, _) = self.instance_identity.get(inst)?;
        primary.rsplit_once("::").map(|(p, _)| p.to_string())
    }

    /// D198: 把一个**模板实参** destructuring 成 (它所属的主模板注册名, 具体实参表).
    ///
    /// 两种形态:
    /// - `Template{name, args}`: 单态化**之前**的写法 (`int_traits<gw<storage>>`
    ///   在源模板体里), 直接就是 (主模板, 实参).
    /// - `Class(n)`: 单态化**之后**的实例名 (`__dcc_template_gw_storage`), 只能查
    ///   [`TemplateRegistry::instance_identity`] —— 只有真正实例化过的类才有身份,
    ///   普通类 / 前置声明类查不到, 因而**不会**被特化模式误认成特化 (宁缺不假).
    fn destructure_specialization(&self, ty: &MangleType) -> Option<(String, Vec<MangleType>)> {
        match ty {
            MangleType::Template { name, args } => Some((self.canonical_name(name), args.clone())),
            MangleType::Class(n) => self
                .instance_identity
                .get(n)
                .map(|(p, a)| (self.canonical_name(p), a.clone())),
            _ => None,
        }
    }

    /// D2xx: 把一条**特化模式**的实参表补齐到主模板的完整元数 —— 与实参侧的
    /// [`Self::fill_template_id`] 是同一事实 ([temp.arg]/9: 省略的尾部实参在**书写处**
    /// 即代入默认) 的两面: 模式里同样可以省略 (`template <class T> struct X<T>`
    /// 实为 `X<T, int>`)。实参侧归一后, 模式侧不补就会永远少一段而静默不匹配。
    ///
    /// 只补**能证明**的默认, 且绝不放宽:
    /// - 代入后恰好等于模式里已有的某一段 -> **复用那一段** (必须整段复用而不是按名
    ///   引用: 主模板形参名与模式形参名不必一致, `template <bool A, bool B> struct
    ///   int_traits <wide_int_ref_storage <A> >` 里省略的 `HDP = SE` 就是模式的第 0 段);
    /// - 闭合常量 -> `Const`; 不含任何模式形参名的类型 -> `Concrete` (同一 `type_key` 口径);
    /// - 其余 (依赖限定名、指进 `Ptr`/`Ref`/`Spec` 段的默认) -> 停止补齐, 维持既有
    ///   「段数不符 => 不匹配」的干净结果。绝不把补不出来的段放宽成通配 `Formal`,
    ///   那会让模式静默接受更泛的实参 (静默错值红线)。
    fn pad_pattern_args(&self, primary: &str, pats: &[PatternArg]) -> Vec<PatternArg> {
        let td = match self.find(primary) {
            Some(t) => t,
            None => return pats.to_vec(),
        };
        if td.is_variadic_param.iter().any(|&p| p) {
            return pats.to_vec();
        }
        let n = td.param_names.len();
        if pats.len() >= n {
            return pats.to_vec();
        }
        // 模式段 -> 与主模板形参**下标对齐**的伪实参 (代入默认式用)。只有
        // `Formal`/`Const`/`Concrete` 三段给得出; 其余用 `Auto` 占位, 补齐结果里
        // 只要还留着 `Auto` 就说明默认式引用了表达不了的段 -> 拒绝补齐。
        let mut out: Vec<PatternArg> = pats.to_vec();
        let mut pseudo: Vec<MangleType> = pats.iter().map(pattern_arg_pseudo).collect();
        for i in out.len()..n {
            let Some(d) = self.default_at(td, i, &pseudo, 0) else {
                return pats.to_vec();
            };
            let d_key = type_key(&d);
            let padded: Option<PatternArg> =
                if matches!(d, MangleType::Auto | MangleType::DecltypeAuto) {
                    None
                } else if let Some(j) = pseudo.iter().position(|p| type_key(p) == d_key) {
                    Some(out[j].clone())
                } else if let MangleType::NonType(v) = d {
                    Some(PatternArg::Const(v))
                } else if mentions_params(&d, &pattern_formal_names(&out), 0) {
                    None
                } else {
                    Some(PatternArg::Concrete(d_key))
                };
            match padded {
                Some(p) => {
                    out.push(p);
                    pseudo.push(d);
                },
                None => return pats.to_vec(),
            }
        }
        out
    }

    /// D198: 结构化偏特化模式匹配 ([temp.class.spec]/4-5).
    ///
    /// 与旧文本匹配的评分口径**逐位一致** (精确 3 / 指针剥皮 2 / 通配 1), 只是额外
    /// 支持「实参位上是类模板特化」的嵌套模式: `Spec` 记 3 分 (它把该实参位约束到
    /// 一个确定的主模板, 与精确匹配同级), 其子模式继续按同一规则计分.
    /// 形参绑定沿用 M29 的一致性要求 (同形参两次出现必须绑到同一实参).
    fn match_pattern_arg(
        &self,
        pat: &PatternArg,
        arg: &MangleType,
        scope_prefix: &str,
        bindings: &mut Vec<(String, MangleType)>,
        score: &mut usize,
    ) -> bool {
        // 绑定检查: 同形参二次出现时实参键必须一致 (M29), 否则整条模式不匹配.
        let bind =
            |name: &str, ty: &MangleType, bindings: &mut Vec<(String, MangleType)>| -> bool {
                if let Some((_, prev)) = bindings.iter().find(|(n, _)| n == name) {
                    return type_key(prev) == type_key(ty);
                }
                bindings.push((name.to_string(), ty.clone()));
                true
            };
        match pat {
            PatternArg::Formal(name) => {
                *score += 1;
                bind(name, arg, bindings)
            },
            PatternArg::Ptr(inner) => {
                let MangleType::Pointer { to_cv, to, .. } = arg else {
                    return false;
                };
                // 与旧文本匹配同数: `T*` 这一层记 2 分, 且内层形参不再另计
                // (旧实现剥皮后不加分, 改了会动既有排序).
                *score += 2;
                if let PatternArg::Formal(name) = &**inner {
                    // D(vec) [temp.deduct.type]: `T*` 匹配 `const U*` 推得 `T = const U`
                    // —— 所指 cv 必须留在绑定的类型里。旧实现只取 `to` (`U`) 丢掉
                    // `to_cv`, 于是 `default_hash_traits<const void*>` 继承的 `T*`
                    // 偏特化把 `T` 推成 `void`、`value_type = void*`, 顺着
                    // `hash_map<const void*,…>::key_type` 一路丢 const, 最终
                    // `get(const Key&)` 的形参成了 `void* const&`, 调用点报
                    // `invalid conversion from 'const void*' to 'void*&'` (vec.cc)。
                    // cv 为 NONE 时 `MangleType::qualified` 原样返回 to,
                    // 不改任何既有匹配的键/实例名。
                    let bound = MangleType::qualified(*to_cv, Box::new(to.as_ref().clone()));
                    return bind(name, &bound, bindings);
                }
                // D(is-a): 模式 `const T*` 解析成 `Ptr(Cv { const, T })` —— 所指对象的 cv
                // 记在 `Pointer::to_cv` 上, 内层模式必须看得到它。直接拿裸 `to` 往下递归,
                // `Cv` 臂 peel 出的 cv 是 NONE, `covers (const)` 落空 ⇒
                // `template <typename T> struct is_a_helper<const T *>` 这一整族偏特化
                // **从不被选中**, 退回主模板后实例体里的成员模板还带着未代入的 `T`,
                // sema 报 `'T' not found in qualified name` (GCC `is-a.h:203`, print-rtl)。
                // 与上面 Formal 短路同一口径: 先把 `to_cv` 并进所指类型再递归
                // (`qualified` 对 NONE 原样返回, 既有匹配的键与分数都不动)。
                let inner_arg = MangleType::qualified(*to_cv, Box::new(to.as_ref().clone()));
                self.match_pattern_arg(inner, &inner_arg, scope_prefix, bindings, score)
            },
            PatternArg::Ref(inner) => {
                // D311: 只认**左值**引用 —— 与 `PatternArg::RvalueRef` 分家后,
                // `vector<T&>` 的模式再也匹配不上 `vector<int&&>` 的实参 (反过来同)。
                let MangleType::Reference { to, .. } = arg else {
                    return false;
                };
                *score += 2;
                if let PatternArg::Formal(name) = &**inner {
                    return bind(name, to, bindings);
                }
                self.match_pattern_arg(inner, to, scope_prefix, bindings, score)
            },
            PatternArg::RvalueRef(inner) => {
                // D311: 右值引用模式 (`T&&`), 与上一支同数 (剥一层引用记 2 分)。
                let MangleType::RvalueReference { to, .. } = arg else {
                    return false;
                };
                *score += 2;
                if let PatternArg::Formal(name) = &**inner {
                    return bind(name, to, bindings);
                }
                self.match_pattern_arg(inner, to, scope_prefix, bindings, score)
            },
            PatternArg::Cv { cv, to } => {
                // D576 [temp.class.spec] + [temp.deduct]/4: 模式写的这一位必须真的在
                // 实参身上, 而**包含**即可 —— `Q<const T>` 对 `const volatile int`
                // 推得 `T = volatile int` (实测 g++ 给 2), 对 `volatile int` 就不匹配
                // (g++ 退回主模板给 1)。`covers` 是 `D544`/`D534` 那同一份包含关系。
                // 剥完之后按**去限定**的形状继续匹配下层, 与 `MangleType::peel_top_cv`
                // 的口径一致; 引用实参拿不到这一位 ([dcl.ref]/1), 天然走不到这一支。
                let (base, arg_cv) = arg.peel_top_cv();
                if !arg_cv.covers(*cv) {
                    return false;
                }
                // 剥这一层记 1 分, 比 `Ptr`/`Ref` 的 2 分低一等 (限定符不是形状层),
                // 内层形参不再另计 —— 与 `Ptr` 同律, 改了会动既有排序。
                *score += 1;
                if let PatternArg::Formal(name) = &**to {
                    return bind(name, base, bindings);
                }
                self.match_pattern_arg(to, base, scope_prefix, bindings, score)
            },
            PatternArg::Concrete(key) => {
                let key_hit = |candidate: &str| {
                    type_key(arg) == candidate
                        || self.written_const_key(arg).as_deref() == Some(candidate)
                };
                if key_hit(key) {
                    *score += 3;
                    return true;
                }
                // D208 ([temp.arg.nontype] / [temp.type]/1): 键不等**不等于**不是同一个
                // 实体。当实参位上是一个**具名常量**节点 (使用点手写的 `ns::NAME`, 或
                // 由默认实参折叠出来的同形状节点, 见 [`Self::member_const_written_name`])
                // 而模式段写的是同一个限定名时, 两者指的就是同一个常量 —— 按**声明身份**
                // 判等 ([basic.scope.namespace]: 一个作用域里一个名字只绑一个实体)。
                // 这条通道只在「两侧书写名相同」时打开, 不参与任何数值猜测; 反例
                // (`pct<T,1>` 与 `pct<T,wi::VAR>` 混写) 仍需真实整数才能判, 见报告。
                //
                // D375 [basic.lookup.unqual]: 模式侧的**裸名**要按**声明作用域**解释。
                // `binary_traits<T1,T2,VAR_PRECISION,FLEXIBLE_PRECISION>` (wide-int.h:482)
                // 的枚举量写在 `namespace wi` 里, 实参侧由默认实参折叠成
                // `wi::VAR_PRECISION`; 逐字比键 (`VAR_PRECISION` vs `wi_VAR_PRECISION`)
                // 永远不等, 偏特化静默不选 -> `::result_type` 类型链解析失败。
                // 这里把裸名补成作用域链上每一层限定形态再比 (只新增匹配, 不改既有键)。
                if !scope_prefix.is_empty() && !key.contains(' ') {
                    let mut prefix = scope_prefix;
                    loop {
                        let qualified = format!("{}_{}", prefix.replace("::", "_"), key);
                        if key_hit(&qualified) {
                            *score += 3;
                            return true;
                        }
                        match prefix.rsplit_once("::") {
                            Some((outer, _)) => prefix = outer,
                            None => break,
                        }
                    }
                }
                false
            },
            PatternArg::Const(v) => match arg {
                MangleType::NonType(a) if *a == *v => {
                    *score += 3;
                    true
                },
                _ => false,
            },
            // D334: 包展开段只在 `pick_partial` 的末段吸收处调用 (那里会把整段剩余
            // 实参绑成 `VariadicPack`)。嵌套 `Spec` 里若出现它, 按「单个实参也是
            // 一元包」绑定, 不新造第二条匹配口径。
            PatternArg::Pack(inner) => {
                *score += 1;
                if let PatternArg::Formal(name) = &**inner {
                    return bind(name, &MangleType::VariadicPack(vec![arg.clone()]), bindings);
                }
                self.match_pattern_arg(inner, arg, scope_prefix, bindings, score)
            },
            PatternArg::Spec { primary, args } => {
                let (owner, concrete) = match self.destructure_specialization(arg) {
                    Some(p) => p,
                    None => return false,
                };
                // 模式里的模板名与实例所属主模板必须是**同一个**模板 (限定名先过
                // `canonical_name` 归一, 与注册/实例化同源).
                let pat_owner = self.canonical_name(primary);
                if pat_owner != owner {
                    return false;
                }
                // D2xx: 嵌套模式同样可能省略带默认的实参 (`int_traits<wide_int_ref
                // _storage<SE>>` 对 `template<bool SE, bool HDP = true>`), 补齐后才比
                // 段数 —— 两侧都归一到主模板声明的完整元数是匹配的唯一前提。
                let sub_pats = self.pad_pattern_args(&pat_owner, args);
                if concrete.len() != sub_pats.len() {
                    return false;
                }
                *score += 3;
                for (sub, actual) in sub_pats.iter().zip(concrete.iter()) {
                    if !self.match_pattern_arg(sub, actual, scope_prefix, bindings, score) {
                        return false;
                    }
                }
                true
            },
        }
    }

    /// 选择偏特化: 若实参匹配某偏特化模式, 返回 (特化声明, 形参名, 实参)
    /// 实现 GCC/Clang 风格的 specialization 排序:
    /// 多个偏特化匹配时, 选最特化 (most specialized) 的那个.
    /// 特化度评分: 精确匹配 > 指针/引用模式匹配 > 通配符匹配.
    pub fn pick_partial(
        &self,
        name: &str,
        args: &[MangleType],
    ) -> Option<(CppDecl, Vec<String>, Vec<MangleType>)> {
        let name = self.canonical_name(name);
        let name = name.as_str();
        // D2xx: 与 `instantiate_class` 同一口径 —— 实参表先过折叠 + 省略默认实参补齐
        // (嵌套 template-id 由 `fold_args` 的 `Template` 臂归一), 才能和按完整元数
        // 书写的模式比段数。`pick_partial` 也是 `lower.rs` 的直接入口, 不能只靠调用方。
        let filled = self.fill_default_args_for_matching(name, &self.fold_args(args));
        let args = filled.as_slice();
        let arg_keys: Vec<String> = args.iter().map(type_key).collect();
        if ntf_trace_on() {
            eprintln!(
                "[ntf] pick_partial {} written=[{}] -> matched=[{}]",
                name,
                args.iter().map(type_key).collect::<Vec<_>>().join(","),
                arg_keys.join(","),
            );
            for p in self.partials.iter().filter(|p| p.name == name) {
                let pat = match &p.patterns {
                    Some(ps) => ps.iter().map(ntf_pat_key).collect::<Vec<_>>().join(","),
                    None => format!("<text-only {:?}>", p.pattern_text),
                };
                eprintln!(
                    "[ntf]   partial {} params=[{}] patterns=[{}] padded=[{}]",
                    p.name,
                    p.param_names.join(","),
                    pat,
                    match &p.patterns {
                        Some(ps) => self
                            .pad_pattern_args(name, ps)
                            .iter()
                            .map(ntf_pat_key)
                            .collect::<Vec<_>>()
                            .join(","),
                        None => "-".to_string(),
                    },
                );
            }
        }
        let mut candidates: Vec<(usize, &PartialSpecEntry)> = Vec::new();
        // 每个候选记录其形参绑定 (形参名 → 实参类型),
        // 偏特化形参表与主模板不同 (如 `conditional<false, T, F>` 声明
        // <typename T, typename F> 但 pattern 占 3 个主实参位),
        // 返回时按偏特化形参名对齐, 不能直接用主实参列表
        let mut candidate_binds: Vec<Vec<(String, MangleType)>> = Vec::new();
        for p in &self.partials {
            if p.name != name {
                continue;
            }
            // D198: 结构化模式优先 ([temp.class.spec]/4-5). 这条通道是唯一能表达
            // 「模式实参本身是类模板特化」`int_traits<generic_wide_int<storage> >`
            // (GCC `wide-int.h:1026`) 的地方: 旧文本比对拿 `generic_wide_int<storage>`
            // 去比单态化后的实例名 `__dcc_template_gw_storage`, 永远比不中, 于是
            // 偏特化**静默不选**、退回主模板取值 (实测 `sev=0`, g++ 是 `sev=1`).
            // 结构化解析失败 (`patterns == None`) 或结构化不匹配时, 原样走下面的
            // 旧文本通道 —— 只增能力, 不收紧既有匹配.
            if let Some(pats) = &p.patterns {
                // D595: 模式里的**具名常量**段先按同一座真源折成值 (`wi::VAR_PRECISION`
                // → `Const(2)`), 与实参侧折叠同口径; 认不出的段原样留着, 旧通道不动。
                let seg_texts = split_pattern_args(&p.pattern_text);
                let resolved = self.resolve_pattern_consts(&seg_texts, pats, &p.scope_prefix);
                // D2xx: 模式侧同样可能省略带默认的尾部实参 (`template <class T>
                // struct X<T>` 实为 `X<T, int>`) —— 实参侧已按 [temp.arg]/9 归一到
                // 完整元数, 模式侧必须用**同一个真源**补齐, 否则两边段数永远差一。
                let pats_owned = self.pad_pattern_args(name, &resolved);
                let pats = pats_owned.as_slice();
                // D334 [temp.variadic]: 末段是形参包展开 (`sum<N0, N1toN...>`) 时,
                // 包不是「一个」实参, `pats.len() == args.len()` 这道闸会把它挡在
                // 门外 -> 偏特静默不选 -> 类内初值折不出值。固定段逐位匹配后,
                // 把剩余实参整段绑成 `VariadicPack` 交给包形参 (复用 Formal 臂的
                // bind, 不另造一份同名一致性判据)。包只能出现在末段。
                let pack_tail = matches!(pats.last(), Some(PatternArg::Pack(_)));
                let fixed = pats.len() - usize::from(pack_tail);
                let len_ok = if pack_tail {
                    args.len() >= fixed
                } else {
                    pats.len() == args.len()
                };
                if len_ok {
                    let mut sbindings: Vec<(String, MangleType)> = Vec::new();
                    let mut sscore = 0usize;
                    let mut sok = true;
                    for (pt, aty) in pats[..fixed].iter().zip(args[..fixed].iter()) {
                        if !self.match_pattern_arg(
                            pt,
                            aty,
                            &p.scope_prefix,
                            &mut sbindings,
                            &mut sscore,
                        ) {
                            sok = false;
                            break;
                        }
                    }
                    if sok && pack_tail {
                        if let Some(PatternArg::Pack(inner)) = pats.last() {
                            let rest = MangleType::VariadicPack(args[fixed..].to_vec());
                            if !self.match_pattern_arg(
                                inner,
                                &rest,
                                &p.scope_prefix,
                                &mut sbindings,
                                &mut sscore,
                            ) {
                                sok = false;
                            }
                        }
                    }
                    if sok {
                        candidates.push((sscore, p));
                        candidate_binds.push(sbindings);
                        continue;
                    }
                }
            }
            let patterns: Vec<&str> = p.pattern_text.split(',').collect();
            if patterns.len() != arg_keys.len() {
                continue;
            }
            // 计算匹配度和特化度分数
            let mut specificity: usize = 0;
            let mut all_match = true;
            // 同一形参名在 pattern 中多次出现时, 绑定必须一致
            // (如 `is_same<T, T>` 对 [int, long] 不匹配, 对 [int, int] 匹配)
            let mut bindings: Vec<(String, MangleType)> = Vec::new();
            for (pat, (arg, arg_ty)) in patterns.iter().zip(arg_keys.iter().zip(args.iter())) {
                let pat = pat.trim();
                let pat_key = pat.replace('*', "").trim().to_string();
                // 检查/记录形参绑定; 同名二次出现时实参必须一致
                // `arg_key` 是本次参与比较的实参键: 通配符分支部它就是整个
                // 实参的键, 指针分支部则是剔掉一层 `*` 后的键 (与绑定的
                // 形参类型保持一致, 否则同一个 `T` 出现两次时永不可能相等).
                let bind_check = |bindings: &mut Vec<(String, MangleType)>,
                                  name: &str,
                                  arg_ty: &MangleType,
                                  arg_key: &str,
                                  all_match: &mut bool| {
                    if let Some((_, prev)) = bindings.iter().find(|(n, _)| n == name) {
                        if type_key(prev) != arg_key {
                            *all_match = false;
                        }
                    } else {
                        bindings.push((name.to_string(), arg_ty.clone()));
                    }
                };
                if pat.ends_with('*') && arg.starts_with("p_") {
                    // 指针模式：`T*` 匹配 `p_<T>` 编码
                    if pat_key == "T" || arg.contains(&pat_key) {
                        specificity += 2; // 指针模式比通配符更特化
                                          // 注意必须用**去掉 `*` 后**的 `pat_key` 判断形参名:
                                          // pattern 文本是 `T*`, 形参表里是 `T`, 直接拿 `T*`
                                          // 去比对永远不相等, 于是 `T` 根本没有绑定, 后面的
                                          // `bound` 兜底逻辑会塞进**整个指针实参**, 使得
                                          // `iterator_traits<T*>::value_type` 的 `T` 变成 `int*`
                                          // (sizeof 从 4 变 8), 指针特化整体失效.
                        if Self::is_param_name_internal(&pat_key, &p.param_names) {
                            // 形参 `T` 绑的是**被指对象**, 不是整个指针:
                            // `iterator_traits<T*>` 里 `typedef T value_type` 对
                            // `int*` 必须得到 `int` (绑成 `int*` 则 sizeof 从 4
                            // 变成 8, 指针特化整体失效).
                            let (bound_ty, bound_key) = match arg_ty {
                                MangleType::Pointer { to: inner, .. } => {
                                    ((**inner).clone(), arg.trim_start_matches("p_").to_string())
                                },
                                other => (other.clone(), arg.clone()),
                            };
                            bind_check(
                                &mut bindings,
                                &pat_key,
                                &bound_ty,
                                &bound_key,
                                &mut all_match,
                            );
                        }
                    } else {
                        all_match = false;
                        break;
                    }
                } else if pat_key.is_empty() {
                    all_match = false;
                    break;
                } else if pat_key == *arg {
                    // 精确匹配：最特化
                    specificity += 3;
                } else if let (Some(pv), Some(av)) =
                    (Self::parse_non_type_pattern(&pat_key), Self::parse_non_type_pattern(arg))
                {
                    // 非类型实参匹配 (`conditional<false, T, F>` 的
                    // pattern `false` 与实参 NonType(0)). pattern 与实参
                    // key 都是编译期常量字面量，值相等才匹配.
                    if pv == av {
                        specificity += 3;
                    } else {
                        all_match = false;
                        break;
                    }
                } else if Self::is_param_name_internal(pat, &p.param_names) {
                    // 通配符: 匹配任意类型, 最不特化; 需绑定一致
                    bind_check(&mut bindings, &pat_key, arg_ty, arg, &mut all_match);
                    specificity += 1;
                } else {
                    all_match = false;
                    break;
                }
                if !all_match {
                    break;
                }
            }
            if all_match {
                candidates.push((specificity, p));
                candidate_binds.push(bindings);
            }
        }
        if candidates.is_empty() {
            return None;
        }
        // 选特化度最高的候选 (分数越大越特化)
        // 按 specificity 排序时同步取该候选的绑定表
        type Ranked<'a> = (usize, &'a PartialSpecEntry, Vec<(String, MangleType)>);
        let mut ranked: Vec<Ranked<'_>> = candidates
            .into_iter()
            .zip(candidate_binds)
            .map(|((s, p), b)| (s, p, b))
            .collect();
        ranked.sort_by_key(|r| std::cmp::Reverse(r.0));
        let (_, p, bindings) = &ranked[0];
        // 按偏特化形参名对齐绑定值; pattern 中未出现的形参
        // (极少见) 用主实参同位置兜底, 保证 substitute 不越界
        let bound: Vec<MangleType> = p
            .param_names
            .iter()
            .enumerate()
            .map(|(i, pn)| {
                bindings
                    .iter()
                    .find(|(n, _)| n == pn)
                    .map(|(_, t)| t.clone())
                    .unwrap_or_else(|| args.get(i).cloned().unwrap_or(MangleType::Int))
            })
            .collect();
        Some((p.decl.clone(), p.param_names.clone(), bound))
    }

    /// M55/D169: 查已实例化类 `name<args>` 中的嵌套 **typedef 成员** `member`,
    /// 返回它的目标类型.
    ///
    /// `enable_if<B,T>::type` / `iterator_traits<P>::value_type` / `traits_type::int_type`
    /// 这类**依赖类型名**在 AST 里是 `TplMember`, 它的含义是“取实例类里的一个
    /// 类型别名”, 而不是“名为 `inst::type` 的类”。实例必须已由 `instantiate_class`
    /// 进入 `inst_cache` (引用点的 `collect_template_refs_*` 会触发实例化)。
    ///
    /// D212: 这一段是**两段**形态 (`头<实参> :: 成员`) 的便捷入口; 更长的限定类型 id
    /// 走 [`Self::resolve_type_chain`]。两者共用 [`Self::class_alias_target`] 这一条
    /// 别名规则 —— 注册表里只有一份「类体里的 typedef / 成员别名模板如何取目标」。
    pub fn instance_typedef(
        &self,
        name: &str,
        args: &[MangleType],
        member: &str,
        member_args: &[MangleType],
    ) -> Option<MangleType> {
        let c = self.instance_class_of(name, args)?;
        self.class_alias_target(&c, member, member_args)
    }

    /// [class.base.init]/2: 类 `class` 的直基里，书写名为 `base` 的**唯一**模板基类的
    /// 实参表 (`None` = 没这枚基类, 或同名两枚 ⇒ 有歧义)。
    ///
    /// 唯一读者是 native 的 mem-initializer-id 改写：`: Base<goal_t, candidate_t> (x)`
    /// 里的 `goal_t` / `candidate_t` 是**基类自己的成员 typedef**（继承进派生类作用域），
    /// 派生类书写点没有那条作用域，只能借这枚基类的实参表把实参折回目标类型。
    /// 抗歧义判据与 native 的 `base_id_map` 同一条：同名两枚就不猜。
    pub fn unique_template_base_args(&self, class: &str, base: &str) -> Option<Vec<MangleType>> {
        let info = self.plain_classes.get(class)?;
        let mut hits = info
            .bases
            .iter()
            .filter(|(n, a)| n == base && !a.is_empty());
        let first = hits.next()?;
        if hits.next().is_some() {
            return None;
        }
        Some(first.1.clone())
    }

    /// D212: 取头段 `name<args>` 的类体。
    ///
    /// 修前只认 `inst_cache` (「实例必须已在缓存里, 由引用点触发实例化」)。那个前提
    /// 在**折叠一条限定链**的路上不成立: [`Self::fold_arg`] 解释 `X<args>::m` 时正需要
    /// `X<args>` 的体, 而它发生在 `instantiate_class` 建出任何实例**之前** —— 实测
    /// `is_same<typename tr_typedef<int>::val, int>` 在折叠处 `cached=false`, 链折不动,
    /// 两个实参于是是两个键, 偏特 `is_same<A,A>` 选不中, 静默交 `0` (`D592`)。
    /// [temp.inst]/7: 确定实参类型本身就**需要**那枚特化, 所以这里按需把**同一座**决定
    /// ([`Self::plan_class_inst`], 纯函数那一半) 算一遍: 不写缓存, 也不记 D301/D440/D451
    /// 的账 —— 真正的实例化仍在使用点由 [`Self::instantiate_class`] 完成, 账照旧记。
    ///
    /// 环预算: 按需实例化的实参表里可以再套一条链 (实例化 A 要看 B, 看 B 又回头要 A),
    /// 而 `fold_arg` 自己的 `depth` 每进一次折叠都从 0 起算, 帮不上这一层。少了这把全局
    /// 刻度就是「无界 = 整机 OOM」那一本账 (见 `D321`)。
    fn instance_class_of(&self, name: &str, args: &[MangleType]) -> Option<ClassDecl> {
        let name = self.canonical_name(name);
        ON_DEMAND_PLAN.with(|cell| {
            let depth = cell.get();
            if depth >= MAX_ON_DEMAND_PLAN {
                return None;
            }
            cell.set(depth + 1);
            let got = (|| {
                if !self.template_args_are_materializable(&name, args) {
                    return None;
                }
                // [temp.arg.nontype]: 实参表折叠后才能命中 `enable_if<true, T>` 这类实例。
                let args = self.fold_args(args);
                if let Some(inst) = self.inst_cache.get(&Self::key_for(&name, &args)) {
                    return match inst {
                        CppDecl::Class(c) => Some(c.clone()),
                        _ => None,
                    };
                }
                let filled = self.fill_default_args_for_matching(&name, &args);
                self.plan_class_inst(&name, &filled, &self.inst_cache)
                    .and_then(|plan| match plan.inst {
                        CppDecl::Class(c) => Some(c),
                        _ => None,
                    })
            })();
            cell.set(depth);
            got
        })
    }

    /// D212: **限定类型 id 链的唯一解析真源。**
    ///
    /// `name<args> :: l1[a1] :: l2[a2] :: … :: ln[an]` 逐链接下钻**已实例化的类体**
    /// (每一层的成员名要么是别名 → 目标, 要么是嵌套类 / 成员类模板 → 那一层的类体),
    /// 直到最后一个链接给出类型。深度没有上界: GCC `gcc/poly-int.h:461-463` 与
    /// `gcc/wide-int.h` 的 `friend` 声明都是 3 段以上, 而 [basic.types] 的
    /// qualified-type-id 语法本身递归。
    ///
    /// 解析不出来一律返回 `None` 并由调用点**如实硬诊断** (绝不退回“当成某个类名”
    /// 之类的近似 —— D212 之前那条 `Class(实例名::成员)` 兜底就是把类型猜成了名字)。
    /// D599: 判定一条限定链能否在**模板定义体**里结构性折开 (无需实例化)。这是
    /// 「依赖型限定 id 只是因本 TU 定义期不实例化而折不开」与「链上根本没有那枚成员」
    /// 的判别器: 前者应放行为占位类 (GCC `poly_coeff_traits<C,…>::init_cast<unsigned>::type`
    /// 这类), 后者必须如实硬错 (守 `unknown_qualified_type_still_errors` 与
    /// `d499_qualified_type_id_in_a_member_template_ctor_folds_or_refuses` 那枚 `::nope` 护栏)。
    /// 复用与实例链同一座桥 ([`Self::resolve_links`]), 只是把头段从「实例类体」换成
    /// 「模板定义类体」(来自 [`TemplateDecl::decl`])。
    pub fn definition_chain_resolves(&self, name: &str, tail: &[TplSegment]) -> bool {
        // D599: 头段名可能是**非限定**写法 (如 `poly_coeff_traits` 实是 `wi::poly_coeff_traits`,
        // 登记表按完整命名空间名存). 先精确查, 失败再按「非限定尾段」回退找 (同一枚模板在
        // 不同书写点可能以不同命名空间前缀登记, 取定义体里能折开链的那一枚)。
        let tail_name = name.rsplit("::").next().unwrap_or(name);
        let mut cands: Vec<&TemplateDecl> = Vec::new();
        if let Some(td) = self.find(name) {
            cands.push(td);
        } else if let Some(indices) = self.template_short_name_indices.get(tail_name) {
            for &i in indices {
                cands.push(&self.templates[i]);
            }
        }
        for td in &cands {
            if let CppDecl::Class(decl) = &td.decl {
                if self.resolve_links(decl, tail, 0).is_some() {
                    return true;
                }
            }
        }
        false
    }

    pub fn resolve_type_chain(
        &self,
        name: &str,
        args: &[MangleType],
        tail: &[TplSegment],
    ) -> Option<MangleType> {
        if tail.is_empty() {
            return None;
        }
        if ntf_trace_on() {
            let canon = self.canonical_name(name);
            let key = Self::key_for(&canon, &self.fold_args(args));
            eprintln!(
                "[ntf] resolve_type_chain name={} args=[{}] key={} cached={} tail=[{}]",
                name,
                args.iter().map(type_key).collect::<Vec<_>>().join(","),
                key,
                self.inst_cache.contains_key(&key),
                tail.iter()
                    .map(|s| s.name.clone())
                    .collect::<Vec<_>>()
                    .join("::")
            );
        }
        let class = self.instance_class_of(name, args)?;
        self.resolve_links(&class, tail, 0)
    }

    /// D443: 把**文本形态**的嵌套类型名 (`A::m`, parser 的 flat `Class("A::m")` 写法)
    /// 交给限定链的唯一真源 [`Self::resolve_links`] 解释。
    ///
    /// 为什么必须有这一条: sema 的类作用域只为**普通类**建立, 实例类 (`__dcc_template_*`)
    /// 在符号表里根本没有类作用域, 而 `typedef hash_table<mem_usage_hasher> mem_map_t;`
    /// 之后的 `mem_map_t::iterator` 问的正是那份实例类体 (GCC `gcc/alloc-pool.c:52` 的
    /// `static mem_map_t::iterator mti;`) —— 只按符号找就得到
    /// `unknown class type: mem_map_t::iterator`。
    ///
    /// 头段先过 [`Self::fold_arg`]: 命名空间别名 (D291) 与成员别名 (D235) 的折叠、
    /// template-id 元数归一全在那一处, 与模板实参的身份判定同一口径; 折完之后
    /// `mem_map_t::iterator` 与 `hash_table<hasher,false>::iterator` 就是**同一条链**,
    /// 不存在第二套规则。折不出实体时返回 `None` (调用点如实报错, 不猜)。
    pub fn nested_type_name_through_registry(&self, text: &str) -> Option<MangleType> {
        let pos = text.rfind("::")?;
        let (head, member) = (&text[..pos], &text[pos + 2..]);
        if head.is_empty() || member.is_empty() {
            return None;
        }
        // D1112: 头段可能是**带实参的 template-id 文本** (`int_hash<unsigned
        // long, 0, 1>::value_type`), 直接当 `Class("int_hash<...>")` 折叠既不
        // 识别成模板也不认识其中的非类型实参 ⇒ 嵌套成员查不到, 整段名字落到
        // `unknown type name` (diagnostic-format-text 的 add)。先用与 sema
        // 文本解析同一只函数把 template-id 折成 MangleType::Template (它的实参
        // 含布尔/整型常量强转时也被正确识别), 再交回既有折叠链。非 template-id
        // 的普通类名原样交回, 既有口径逐字不变。
        let head_ty = if head.contains('<') {
            crate::cpp::native::mangle_type_from_text(head)
        } else {
            MangleType::Class(head.to_string())
        };
        let folded = self.fold_arg(&head_ty, 0);
        // 只认「头段折出来就是一个类实体」的形态 (类名 / template-id); 链式限定头
        // (`A::B::m` 里 A 又是别名) 由调用方那 8 跳循环逐段走进来, 不在这里另开一套。
        if let Some(class) = self.class_decl_of_type(&folded) {
            let tail = vec![TplSegment::new(member)];
            return self.resolve_links(&class, &tail, 0);
        }
        // D442c: 头段是**普通类**时没有 `ClassDecl`, 上面必然落空 —— 它的 typedef
        // 目标在 `member_typedefs`、基类链在 `plain_classes`。不补这一格,
        // `cgraph_edge_hasher::value_type` (继承 `ggc_ptr_hash<T>` ->
        // `pointer_hash<T>::value_type`) 在 sema 侧报 `unknown class type`
        // (GCC diagnostic-spec.cc 首错)。复用与实例链同一座普通类走查, 不另立规则。
        if let MangleType::Class(n) = &folded {
            return self.find_plain_class_alias(n, member, &mut Vec::new(), 0);
        }
        None
    }

    /// D(opts-diagnostic): 实例类书写点里以**裸成员 typedef 名**作模板实参时,
    /// 在实例化请求发出之前把它折成真正的目标类型。
    ///
    /// 属主只有一个来源 —— 走查器手上那枚声明的类名, 且必须是已经单态化的实例
    /// 类名; 名字解析走 D443 立的唯一真源
    /// [`Self::nested_type_name_through_registry`]。**绝不按裸名去全表猜一个同名
    /// typedef** (D612/D268/D613): `gcc/hash-table.h` 的析构里
    /// `Allocator<value_type>::data_free (m_entries)`, `value_type` 是
    /// `hash_table<...>` 的成员 typedef, 留成裸名就会生成一枚从未存在过的
    /// `__dcc_template_xcallocator_value_type`, 其形参在 sema 里再被同名全局
    /// typedef 劫持成 `char *` (`invalid conversion from 'unsigned long *' to
    /// 'char * *'`)。
    ///
    /// 只在「owner 实例类体里确有这枚成员别名, 且折出的目标不是它自己」时改写;
    /// 其余一律原样交回, 不猜、不静默换名。
    pub fn fold_member_typedef_args(
        &self,
        owner: Option<&str>,
        args: &[MangleType],
    ) -> Option<Vec<MangleType>> {
        let owner = owner?;
        if !is_instance_class_name(owner) {
            return None;
        }
        let mut changed = false;
        let mut out = Vec::with_capacity(args.len());
        for a in args {
            let MangleType::Class(n) = a else {
                out.push(a.clone());
                continue;
            };
            // 限定名 / template-id / 实例名都不是「本类成员别名的裸写」, 交给既有
            // 解析路径; 这里只处理那一个裸名位置。
            if n.is_empty() || n.contains("::") || n.contains('<') || is_instance_class_name(n) {
                out.push(a.clone());
                continue;
            }
            let Some(target) = self.nested_type_name_through_registry(&format!("{owner}::{n}"))
            else {
                out.push(a.clone());
                continue;
            };
            let terminal = self.fold_nested_type_to_terminal(&target, 0);
            // 自指别名 (`typedef X X;`): 折过去只是把一种依赖写法换成另一种。
            if terminal == *a {
                out.push(a.clone());
                continue;
            }
            changed = true;
            out.push(terminal);
        }
        changed.then_some(out)
    }

    /// 同一判据的**声明级**形状: 给出「裸成员 typedef 名 → 终态」的代入表, 供
    /// 走查器在展开一枚实例类声明之前把整棵 AST 一次归一。
    ///
    /// 为什么要整棵归一: 实例化请求 (`RefItem.args`) 与表达式节点
    /// (`CppExpr::TplStaticAccess.args`) 是同一份源码书写的两个副本, 只归一前者
    /// 会让 `replace_template_types_in_expr` 仍按裸名去查一枚不存在的实例,
    /// 原节点漏到 sema 报 `undeclared tpl static access`。两处必须同源。
    pub fn member_typedef_bindings(&self, owner: Option<&str>) -> (Vec<String>, Vec<MangleType>) {
        let Some(owner) = owner else {
            return (Vec::new(), Vec::new());
        };
        if !is_instance_class_name(owner) {
            return (Vec::new(), Vec::new());
        }
        let Some(class) = self.class_decl_of_type(&MangleType::Class(owner.to_string())) else {
            return (Vec::new(), Vec::new());
        };
        let mut names = Vec::new();
        let mut targets = Vec::new();
        for m in &class.members {
            if let CppDecl::Typedef { name, .. } = m {
                if name.is_empty() || name.contains("::") || name.contains('<') {
                    continue;
                }
                // 判据逐字复用 [`Self::fold_member_typedef_args`]: 折不动 / 自指的
                // 名字不进表, 不另造第二套「哪些别名可折」的规则。
                let probe = [MangleType::Class(name.clone())];
                if let Some(out) = self.fold_member_typedef_args(Some(owner), &probe) {
                    if out[0] != probe[0] {
                        names.push(name.clone());
                        targets.push(out[0].clone());
                    }
                }
            }
        }
        (names, targets)
    }

    /// 别名目标自身可能仍是 `X<Args>::member` 形态的限定链
    /// (`typedef typename Descriptor::value_type value_type;`), 逐跳问同一座
    /// [`Self::resolve_type_chain`] 直到不再有链可解。深度上限只防自指链。
    fn fold_nested_type_to_terminal(&self, ty: &MangleType, depth: u32) -> MangleType {
        const MAX_HOPS: u32 = 8;
        if depth >= MAX_HOPS {
            return ty.clone();
        }
        let folded = self.fold_constant(ty);
        if let MangleType::TplMember { name, args, tail } = &folded {
            if let Some(next) = self.resolve_type_chain(name, args, tail) {
                if next != folded {
                    return self.fold_nested_type_to_terminal(&next, depth + 1);
                }
            }
        }
        folded
    }

    /// D212: 在类体 `class` 的作用域里解释链接序列 `tail` (见
    /// [`Self::resolve_type_chain`] 的语义)。`hop` 只是防环预算: 别名目标指向另一个
    /// 类再往下钻时, 递归深度由源文本的链长决定, 但 `Class(n)` 回查实例可能自指。
    fn resolve_links(
        &self,
        class: &ClassDecl,
        tail: &[TplSegment],
        hop: u32,
    ) -> Option<MangleType> {
        const MAX_CHAIN_HOPS: u32 = 16;
        if tail.is_empty() || hop >= MAX_CHAIN_HOPS {
            return None;
        }
        let (link, rest) = tail.split_first()?;
        // 折叠并补齐链接自己的实参表: 与头段同一口径 ([temp.arg.nontype]), 否则
        // `init_cast<sizeof...(Cs) >= N>` 这类依赖实参永远对不上实例。
        let link_args = self.normalize_member_link_args(class, link, hop)?;
        // (a) 别名链接: typedef / 成员别名模板 → 目标类型
        if let Some(target) = self.class_alias_target(class, &link.name, &link_args) {
            if rest.is_empty() {
                return Some(target);
            }
            // 别名指向的类可以继续作限定符前缀 ([basic.lookup.qual]/1):
            // `typedef Inner alias; alias::type` 与 `Inner::type` 是同一个名字。
            let next = self.class_decl_of_type(&target)?;
            return self.resolve_links(&next, rest, hop + 1);
        }
        // (b) 类链接: 嵌套类 / 成员类模板
        let nested = self.class_member_class(class, &link.name, &link_args)?;
        if rest.is_empty() {
            return Some(MangleType::Class(nested.name.clone()));
        }
        self.resolve_links(&nested, rest, hop + 1)
    }

    /// D212: 类体里名为 `member` 的 **typedef / 成员别名模板 / 嵌套 enum** 的目标类型。
    ///
    /// D442 [class.member.lookup]/1: 本层类体没有这个名字时**沿基类链继续问** ——
    /// 继承来的 typedef 就是派生类的成员。真源必须在这里, 因为整条限定链的解析
    /// ([`Self::resolve_type_chain`]) 只有注册表能做, 而 GCC 的 traits 一系把别名放在
    /// 第三层基类里 (`default_hash_traits<T*> : ggc_ptr_hash<T> : pointer_hash<T>`,
    /// `gcc/hash-traits.h:466` + `:321` + `:167`), `hash_table` 的
    /// `typedef typename Descriptor::value_type value_type;` 只问本层就折不动, 症状是
    /// `cannot resolve qualified type-id 'default_hash_traits<K*>::value_type'`。
    fn class_alias_target(
        &self,
        class: &ClassDecl,
        member: &str,
        member_args: &[MangleType],
    ) -> Option<MangleType> {
        self.find_class_alias(class, member, member_args, &mut Vec::new(), 0)
    }

    /// [`Self::class_alias_target`] 的基类走查实体。`seen` 按**类名**防环: 实例名里
    /// 已带全部实参 ([`instantiated_class_name`]), 同一个名字就是同一个实体, 因此
    /// 这个键既防自指也防菱形重复展开。预算只兜失控形状, 不是语义上界。
    fn find_class_alias(
        &self,
        class: &ClassDecl,
        member: &str,
        member_args: &[MangleType],
        seen: &mut Vec<String>,
        depth: u32,
    ) -> Option<MangleType> {
        const MAX_BASE_DEPTH: u32 = 16;
        if depth >= MAX_BASE_DEPTH || seen.contains(&class.name) {
            return None;
        }
        seen.push(class.name.clone());
        if let Some(target) = self.class_alias_target_here(class, member, member_args) {
            return Some(target);
        }
        for base in &class.bases {
            let base_name = match &base.template_args {
                Some(args) if !args.is_empty() => instantiated_class_name(&base.name, args),
                _ => base.name.clone(),
            };
            let Some(bc) = self.base_class_decl(base) else {
                // D442b: 基类是**普通类**时它的类体不在注册表 (无 `ClassDecl`),
                // `base_class_decl` 必然落空 —— 但普通类的成员 typedef 记在
                // `member_typedefs`、基类链记在 `plain_classes`。不补这一格,
                // `default_hash_traits<nofree_string_hash>::value_type` 的链在
                // `nofree_string_hash` 处断掉, 恰好吃不到 `string_hash::value_type`
                // (GCC diagnostic-format-sarif.cc 的首错)。
                if let Some(target) =
                    self.find_plain_class_alias(&base_name, member, seen, depth + 1)
                {
                    return Some(target);
                }
                continue;
            };
            if let Some(target) = self.find_class_alias(&bc, member, member_args, seen, depth + 1) {
                return Some(target);
            }
            if let Some(target) = self.find_plain_class_alias(&base_name, member, seen, depth + 1) {
                return Some(target);
            }
        }
        None
    }

    /// [`Self::find_class_alias`] 的普通类兜底: 普通类没有 `ClassDecl`, typedef 目标
    /// 与基类分别记在 `member_typedefs` / `plain_classes` 两张表里。只认这两张表
    /// 确有的事实, 查不到就如实返回 `None`, 不猜同名成员。
    fn find_plain_class_alias(
        &self,
        class_name: &str,
        member: &str,
        seen: &mut Vec<String>,
        depth: u32,
    ) -> Option<MangleType> {
        const MAX_BASE_DEPTH: u32 = 16;
        if depth >= MAX_BASE_DEPTH || seen.iter().any(|s| s == class_name) {
            return None;
        }
        seen.push(class_name.to_string());
        let short = short_name(class_name);
        for key in [
            format!("{}::{}", class_name, member),
            format!("{}::{}", short, member),
        ] {
            if let Some(target) = self.member_typedefs.get(&key) {
                return Some(target.clone());
            }
        }
        let info = self
            .plain_classes
            .get(class_name)
            .or_else(|| self.plain_classes.get(short))?;
        for (nb, ab) in &info.bases {
            if ab.is_empty() {
                if let Some(t) = self.find_plain_class_alias(nb, member, seen, depth + 1) {
                    return Some(t);
                }
            } else if let Some(bc) = self.class_decl_of_type(&MangleType::Template {
                name: nb.clone(),
                args: ab.clone(),
            }) {
                if let Some(t) = self.find_class_alias(&bc, member, &[], seen, depth + 1) {
                    return Some(t);
                }
            }
        }
        None
    }

    /// D442: 一条 `BaseSpec` 的类体。基类书写成模板特化时按特化查, 否则按类名查
    /// (两者都走 [`Self::class_decl_of_type`] 这**一个**实体来源, 不另开第二条路)。
    /// 查不到 (普通类的类体不在注册表里 / 依赖基类尚未实例化) 返回 `None`, 调用点
    /// 跳过这个基类 —— 跳过只会让链如实硬诊断, 猜一个同名成员是静默错类型 (红线)。
    fn base_class_decl(&self, base: &crate::cpp::parser::BaseSpec) -> Option<ClassDecl> {
        let ty = match &base.template_args {
            Some(args) if !args.is_empty() => MangleType::Template {
                name: base.name.clone(),
                args: args.clone(),
            },
            _ => MangleType::Class(base.name.clone()),
        };
        self.class_decl_of_type(&ty)
    }

    /// [`Self::class_alias_target`] 的**本层**实体 (不查基类)。
    ///
    /// D169: `member_args` 非空时成员是**成员别名模板**
    /// (`__conditional<C>::template type<I, E>`): 在实例类体里找包装该 typedef 的
    /// 成员模板, 把成员模板形参 (书写序, 含未命名形参占位) 按位代入成员实参表。
    /// 这是「取一个类作用域里的类型别名」的**唯一**规则, `instance_typedef` 与链式
    /// 解析共用它, 不存在第二份实现。
    fn class_alias_target_here(
        &self,
        class: &ClassDecl,
        member: &str,
        member_args: &[MangleType],
    ) -> Option<MangleType> {
        let raw = if member_args.is_empty() {
            class.members.iter().find_map(|m| match m {
                CppDecl::Typedef {
                    name: tn, target, ..
                } if tn == member => Some(target.clone()),
                // D232 [dcl.enum]/2: 类体里写 `enum E { … };` 同样把 `E` 引入成**类型名**
                // —— 它是成员类型名, 与 typedef 同一地位 (scoped enum 亦同)。过去这条
                // 查找只认 `Typedef`, 于是 GCC `machmode.h:36` 的
                // `template<typename T> struct mode_traits { enum from_int {…}; }`
                // 在 `[expr.type.conv]` 的函数式转换
                // `typename mode_traits<T>::from_int (m)` 上取不到类型, 调用点退化成
                // 「把类名当值用」的硬错 (实测 generator 18/26 TU 的首错)。
                // 键的书写沿用嵌套类同一约定 ([`Self::resolve_links`] 返回
                // `Class(嵌套类名)`): 嵌套 enum 也按**自己的名字**登记。
                // D591: 但实例体里的枚举名已经被 [`substitute_decl`] 按 D301 同一座
                // 编码器摊平成 `nested_instance_name(实例名, 短名)` —— 所以这里必须
                // **两种拼写各认一次** (与 [`Self::class_member_class`] 的 D301 分支
                // 同一判据), 只按源短名匹配就会让链在改名后的体里查无此人, 交回
                // `实例::成员` 那种「没有实体背后」的文本 (实测改名第一步就是这个回退)。
                // 交回的是**体里实际登记的那个名字**, 于是它天然全局唯一。
                CppDecl::Enum { name: en, .. }
                    if en == member || *en == nested_instance_name(&class.name, member) =>
                {
                    Some(MangleType::Class(en.clone()))
                },
                _ => None,
            })?
        } else {
            class.members.iter().find_map(|m| match m {
                CppDecl::Template {
                    decl,
                    params: targs,
                    ..
                } => match &**decl {
                    CppDecl::Typedef {
                        name: tn, target, ..
                    } if tn == member => {
                        // 按位配对: 成员模板形参名 (含未命名空串) 与实参一一对应,
                        // 未命名形参不会与任何类型名匹配, 代入自然无副作用。
                        let names: Vec<String> =
                            targs.params.iter().map(|p| p.name.clone()).collect();
                        Some(substitute_type(target, &names, member_args))
                    },
                    _ => None,
                },
                _ => None,
            })?
        };
        Some(self.follow_class_alias_chain(class, raw))
    }

    /// [basic.scope.class]/1: 类体里 `typedef type cast;` 的 `type` 先在**类作用域**
    /// 里解释 —— 它往往就是同一个类里更早的 typedef。
    ///
    /// 不在这里折到底、把裸目标 `Class("type")` 交回 `convert_type`, 名字就会落到
    /// **扁平化后的全局符号表**: GCC `poly-int.h` 里 `poly_int_fullness<false>::type`
    /// 注册的全局别名恰好也叫 `type` (目标是 `poly_int_hungry`), 于是
    /// `poly_result<unsigned short, int>::cast` 被折成那个无关的 tag 类 —— 实测
    /// `operator*` 实例里 `long` 赋值报 `cannot convert 'poly_int_hungry' to 'long'`。
    /// 只要目标仍是本类某个成员 typedef 的名字, 就继续沿类体折 (自带环预算)。
    fn follow_class_alias_chain(&self, class: &ClassDecl, target: MangleType) -> MangleType {
        const MAX_ALIAS_HOPS: usize = 16;
        self.follow_class_alias_chain_depth(class, target, 0, MAX_ALIAS_HOPS)
    }

    /// [`Self::follow_class_alias_chain`] 的递归体: 裸 `Class` 目标沿类体别名链折,
    /// 复合目标 (指针 / 引用 / 数组 / 函数 / 限定 / 模板实参) 下钻各子节点。
    ///
    /// D(opts-diagnostic): 旧实现只折裸 `Class`, 复合目标里的成员 typedef 裸名残留,
    /// 落到扁平全局符号表被同名 typedef 劫持。实测 GCC `typed_splay_tree` 的
    /// `typedef void (*delete_value_fn)(value_type)` 里 `value_type` 没折到
    /// `edited_file*`, 反被全局 `const char*` 别名劫持 ⇒
    /// `invalid conversion from 'edited_file*' to 'char*' in call argument`。
    /// 折叠只用 `class.members` 里确有的 typedef 名 (与裸链同一判据), 不查全局表,
    /// 深度预算兜自指别名。
    fn follow_class_alias_chain_depth(
        &self,
        class: &ClassDecl,
        target: MangleType,
        depth: usize,
        max: usize,
    ) -> MangleType {
        if depth >= max {
            return target;
        }
        match target {
            MangleType::Class(n) => {
                let Some(next) = class.members.iter().find_map(|m| match m {
                    CppDecl::Typedef {
                        name: tn, target, ..
                    } if tn == &n => Some(target.clone()),
                    _ => None,
                }) else {
                    return MangleType::Class(n);
                };
                self.follow_class_alias_chain_depth(class, next, depth + 1, max)
            },
            MangleType::Pointer { to_cv, to } => MangleType::Pointer {
                to_cv,
                to: Box::new(self.follow_class_alias_chain_depth(class, *to, depth + 1, max)),
            },
            MangleType::Reference { to_cv, to } => MangleType::Reference {
                to_cv,
                to: Box::new(self.follow_class_alias_chain_depth(class, *to, depth + 1, max)),
            },
            MangleType::RvalueReference { to_cv, to } => MangleType::RvalueReference {
                to_cv,
                to: Box::new(self.follow_class_alias_chain_depth(class, *to, depth + 1, max)),
            },
            MangleType::Qualified { cv, to } => MangleType::Qualified {
                cv,
                to: Box::new(self.follow_class_alias_chain_depth(class, *to, depth + 1, max)),
            },
            MangleType::Complex(to) => MangleType::Complex(Box::new(
                self.follow_class_alias_chain_depth(class, *to, depth + 1, max),
            )),
            MangleType::Array(to, n) => MangleType::Array(
                Box::new(self.follow_class_alias_chain_depth(class, *to, depth + 1, max)),
                n,
            ),
            MangleType::ArrayDyn(to, b) => MangleType::ArrayDyn(
                Box::new(self.follow_class_alias_chain_depth(class, *to, depth + 1, max)),
                b,
            ),
            MangleType::Function { ret, params } => MangleType::Function {
                ret: Box::new(self.follow_class_alias_chain_depth(class, *ret, depth + 1, max)),
                params: params
                    .into_iter()
                    .map(|p| self.follow_class_alias_chain_depth(class, p, depth + 1, max))
                    .collect(),
            },
            MangleType::Template { name, args } => MangleType::Template {
                name,
                args: args
                    .into_iter()
                    .map(|a| self.follow_class_alias_chain_depth(class, a, depth + 1, max))
                    .collect(),
            },
            other => other,
        }
    }

    /// D212: 类体里名为 `name` 的**嵌套类** (`args` 空) 或**成员类模板** (`args` 非空,
    /// 按 [`substitute_decl`] 代入成员模板自己的形参)。
    ///
    /// 成员类模板的实例名沿用 D115 的嵌套命名规则 (`<owner 实例名>_<段名>`), 实参表
    /// 再拼进名字以保证不同实参是不同实体 —— 与 [`instantiated_class_name`] 的
    /// 「同一个 template-id 只有一个类」口径一致。
    ///
    /// D301: **非模板嵌套类在实例体里也是改过名的** (实例化时 `nested` 表把体内那枚
    /// `CppDecl::Class` 的名字从源短名换成 [`nested_instance_name`], 体内使用点、访问表
    /// 键、符号登记三处都用新名)。所以只按源短名找必然落空, 而落空之后调用方
    /// [`Self::resolve_links`] 给不出类型, [`super::native::replace_template_type`] 只能退回
    /// 拼文本 `实例名::嵌套名` —— 那一拼写从未登记过, 下游报
    /// `unknown class type: __dcc_template_table_int_n5::iterator` (真源
    /// `gcc/hash-set.h:112,135` 的 `typename hash_table<Traits, Lazy>::iterator`,
    /// 实测 D299 之后 18 只 generator TU 的榜首)。
    /// 两个拼写是同一个实体 ([temp.local]/1: 嵌套类名在它的外层类作用域中就是那个名字),
    /// 所以这里把 (owner, 源短名) 再交给**同一个**编码器 [`nested_instance_name`] 问一次,
    /// 不新增第二条命名规则; 且**只对实例名**生效 (见 [`is_instance_class_name`]),
    /// 否则普通类里 `Outer` 的嵌套类 `Outer_inner` 会被 `Outer::inner` 误命中。
    fn class_member_class(
        &self,
        class: &ClassDecl,
        name: &str,
        args: &[MangleType],
    ) -> Option<ClassDecl> {
        if !args.is_empty() {
            let link = TplSegment::with_args(name.to_string(), args.to_vec());
            if !self.member_link_args_are_materializable(class, &link, 0) {
                return None;
            }
        }
        self.find_class_member_class(class, name, args, &mut Vec::new(), 0)
    }

    /// D442 [class.member.lookup]/1: 嵌套**类**名同样是继承得来的成员 —— 与
    /// [`Self::class_alias_target`] 同一条走查规则、同一个防环与预算口径, 区别只在
    /// 「每一层都要用**这一层**的类名铸实例名」(D301 的 `nested_instance_name` 口径),
    /// 所以走查必须带着当前层类体递归, 不能在顶层类体上一次算完。
    fn find_class_member_class(
        &self,
        class: &ClassDecl,
        name: &str,
        args: &[MangleType],
        seen: &mut Vec<String>,
        depth: u32,
    ) -> Option<ClassDecl> {
        const MAX_BASE_DEPTH: u32 = 16;
        if depth >= MAX_BASE_DEPTH || seen.contains(&class.name) {
            return None;
        }
        seen.push(class.name.clone());
        if let Some(nested) = self.class_member_class_here(class, name, args) {
            return Some(nested);
        }
        for base in &class.bases {
            let Some(bc) = self.base_class_decl(base) else {
                continue;
            };
            if let Some(nested) = self.find_class_member_class(&bc, name, args, seen, depth + 1) {
                return Some(nested);
            }
        }
        None
    }

    /// [`Self::class_member_class`] 的**本层**实体 (不查基类)。
    fn class_member_class_here(
        &self,
        class: &ClassDecl,
        name: &str,
        args: &[MangleType],
    ) -> Option<ClassDecl> {
        let (decl, targs) = self.class_member_decl_here(class, name)?;
        if args.is_empty() {
            return match (decl, targs) {
                (CppDecl::Class(c), None) => Some(c.clone()),
                _ => None,
            };
        }
        let targs = targs?;
        let CppDecl::Class(inner) = decl else {
            return None;
        };
        let names: Vec<String> = targs.params.iter().map(|p| p.name.clone()).collect();
        let inst_name = nested_template_instance_name(&class.name, name, args);
        match substitute_decl(&CppDecl::Class(inner.clone()), &names, args, Some(&inst_name)) {
            CppDecl::Class(c) => Some(substitute_class_consts(&c, &names, args)),
            _ => None,
        }
    }

    fn class_member_decl_here<'a>(
        &self,
        class: &'a ClassDecl,
        name: &str,
    ) -> Option<(&'a CppDecl, Option<&'a TemplateArgs>)> {
        let name = self.segment_short_name_of(class, name);
        let flat = if is_instance_class_name(&class.name) {
            nested_instance_name(&class.name, name)
        } else {
            String::new()
        };
        class.members.iter().find_map(|member| match member {
            CppDecl::Class(inner) if inner.name == name || inner.name == flat => {
                Some((member, None))
            },
            CppDecl::Template { decl, params, .. } => {
                let matches = match decl.as_ref() {
                    CppDecl::Class(inner) => {
                        inner.name == name || inner.name == nested_instance_name(&class.name, name)
                    },
                    CppDecl::Typedef { name: inner, .. } => inner == name,
                    _ => false,
                };
                matches.then_some((decl.as_ref(), Some(params)))
            },
            _ => None,
        })
    }

    /// D617: 链尾段名被书写点走查补全成**登记名**时 (`Box` → `__dcc_template_n_tr_int::Box`
    /// 或声明形 `n::tr::Box`), 链下行问的仍是**这一层类体的成员**。
    ///
    /// 段名在语法上是 simple-template-id 的**单个标识符**; 带限定的那一形只可能是
    /// 走查自己补的登记名 (`member_template_home`), 而「`Box` 是哪个类的成员」由
    /// [basic.lookup.qual]/1 的查找点决定 —— 也就是**前一段那个类体**, 不是登记名的
    /// 前缀。故这里一律剥到末段, 交给 [`Self::class_member_class_here`] 在类体里如实查:
    /// 查不到就落空 (硬诊断), 查到了就是那一枚 (前缀说错也改变不了查找点)。
    ///
    /// 不在这里比对前缀的另一条实测理由: 走查的书写点可能把短名归到**别的**类
    /// (`Head<int>::Box<3>` 写在类 `D` 里、`D` 也有成员模板 `Box`), 那时前缀是 `D`
    /// 而查找点是 `Head` —— 拿前缀当判据是**假拒**一枚合法程序 (实测 e1)。
    fn segment_short_name_of<'a>(&self, _class: &ClassDecl, name: &'a str) -> &'a str {
        match name.rsplit_once("::") {
            Some((qual, short)) if !qual.is_empty() && !short.is_empty() => short,
            _ => name,
        }
    }

    /// D212: 把一个**类型**回查成它的类体, 好让限定链继续往里走。
    /// 只认注册表里已有的实体 (实例类 / 按实例名缓存的嵌套类); 普通类的类体不在
    /// 注册表里 (见 [`PlainClassInfo`] 的字段口径), 那种链由 sema 侧的
    /// `Class(限定名)` 通道解析 —— 这里返回 `None`, 调用点如实报错, 不猜。
    fn class_decl_of_type(&self, ty: &MangleType) -> Option<ClassDecl> {
        match ty {
            MangleType::Class(n) => {
                if let Some(c) = self.instance_class_of(n.as_str(), &[]) {
                    return Some(c);
                }
                // 实例名直接当键查 (嵌套类的名字本身就是实例名)
                if let Some(c) = self.inst_cache.iter().find_map(|(_, d)| match d {
                    CppDecl::Class(c) if &c.name == n => Some(c.clone()),
                    _ => None,
                }) {
                    return Some(c);
                }
                // D492: 摊平名也可能是**某枚实例的嵌套类** (`desc<int>` 里的
                // `loc_hash` → `__dcc_template_desc_int_loc_hash`), 它的类体挂在
                // **外层实例**的成员里, 既不是模板也不是 `inst_cache` 的顶层项。
                // 基类写成这一形时 (`template<typename Descriptor> struct
                // default_hash_traits : Descriptor {}` + `mem_location_hash` 是
                // `mem_alloc_description<T>` 的嵌套类), 链在 `base_class_decl`
                // 处断掉, `…::value_type` 只能落回符号表短名搜索并静默捡到
                // 无关类的同名别名 (generator 11 枚 TU 的首错)。
                self.nested_class_decl_by_name(n)
            },
            MangleType::Template { name, args } => {
                self.instance_class_of(name, args).or_else(|| {
                    // D443: 与上面 `Class(n)` 臂同一兜底口径。实例**缓存键**按书写序
                    // (`resolve_args` 补齐默认实参之前/之后、常量子式折叠的时机) 建,
                    // 两条路可能差一段; 而「这个 template-id 的类叫什么」只有一条公式
                    // [`instantiated_class_name`] —— 按公式名在实例表里认同一实体,
                    // 不新增第二条命名规则 (与 D196 给 sema 候选表的理由同一处)。
                    let n = instantiated_class_name(
                        self.canonical_name(name).as_str(),
                        &self.fold_args(args),
                    );
                    self.inst_cache.iter().find_map(|(_, d)| match d {
                        CppDecl::Class(c) if c.name == n => Some(c.clone()),
                        _ => None,
                    })
                })
            },
            _ => None,
        }
    }

    /// D616: 按**名字**取注册表里已有的类体 (实例名 / 摊平的嵌套实例名都认)。
    /// 与 [`Self::class_decl_of_type`] 是同一实体来源, 只是省掉调用点自己拼
    /// `MangleType::Class` 的那层包装 —— 链式静态访问的落地与常量读取都从这一枚
    /// 入口问「这个名字的类体在哪」, 不存在第二份名字扫描。
    pub fn class_decl_named(&self, name: &str) -> Option<ClassDecl> {
        self.class_decl_of_type(&MangleType::Class(name.to_string()))
    }

    /// D616: 限定链上的一条**类链接**给出的类体 (供链式静态访问按段下钻)。
    ///
    /// 与 [`Self::resolve_links`] 逐链接同一顺序: 先问别名 (`typedef` / 成员别名
    /// 模板), 再问嵌套类 / 成员类模板; 链接自带实参时走
    /// [`Self::class_member_class_here`] 的就地代入, 于是交出的类名与类型侧
    /// (`resolve_type_chain`) 逐字一致 —— 表达式侧不能另起一套命名。
    pub fn member_link_instance(&self, owner: &ClassDecl, link: &TplSegment) -> Option<ClassDecl> {
        self.member_link_instance_with_args(owner, link)
            .map(|(class, _)| class)
    }

    pub fn member_link_instance_with_args(
        &self,
        owner: &ClassDecl,
        link: &TplSegment,
    ) -> Option<(ClassDecl, Vec<MangleType>)> {
        let link_args = self.normalize_member_link_args(owner, link, 0)?;
        let class = if let Some(target) = self.class_alias_target(owner, &link.name, &link_args) {
            self.class_decl_of_type(&target)
                .or_else(|| self.class_member_class(owner, &link.name, &link_args))?
        } else {
            self.class_member_class(owner, &link.name, &link_args)?
        };
        Some((class, link_args))
    }

    /// D492: 按**摊平名**取一枚实例的嵌套类类体。
    ///
    /// 嵌套实例类不是 `inst_cache` 的顶层项 (它只是外层实例的一个成员), 而 D451 的
    /// `nested_entity_owner` 正是「这枚摊平名属于哪枚实例」的唯一一份账; 按它回到
    /// 外层实例再逐层下钻。外层自身也可能又是嵌套名, 所以这里递归走同一个
    /// [`Self::class_decl_of_type`] (摊平名逐段变短, 不会成环)。
    fn nested_class_decl_by_name(&self, name: &str) -> Option<ClassDecl> {
        let owner = self.nested_entity_owner.get(name)?.clone();
        let outer = self.class_decl_of_type(&MangleType::Class(owner))?;
        outer.members.iter().find_map(|m| match m {
            CppDecl::Class(c) if c.name == name => Some(c.clone()),
            _ => None,
        })
    }

    /// G13: 查找全特化：精确匹配优先
    ///
    /// 比较前两侧都归一到「声明作用域限定名 + 折叠值 + 省略默认实参补齐」:
    ///  * 显式特化的**声明** (`template<> struct ints_for<generic_wide_int<unextended_tree>,
    ///    VAR_PRECISION>`) 常裸名书写 (位于 `namespace wi` 内), 而类外成员定义/使用点
    ///    (`wi::ints_for<wi::generic_wide_int<wi::unextended_tree>, wi::VAR_PRECISION>`)
    ///    用全称 —— 同一实体两种书写, 不归一就漏匹配, 类外定义于是落到偏特化身上
    ///    (返回类型错位 → 实测 gcc/tree.h 的 `zero` 报 E0500)。偏特化那条通道
    ///    ([`Self::pick_partial`]) 早用 `canonical_name` 做了同样的限定名归一, 这里补上
    ///    全特化这一侧, 两端同口径。
    ///  * `qualify_bare` 只给**声明作用域里确实存在**的类/模板/别名/具名常量补前缀
    ///    (基础类型与已全称的实参不动), 不会把 `int` 之类误补成 `wi::int`。
    ///  * 归一是**单调**的: 旧快路能命中的在这里同样命中, 本函数只是严格更宽松一层。
    pub fn find_full_spec(&self, name: &str, args: &[MangleType]) -> Option<&FullSpecEntry> {
        let canon = self.canonical_name(name);
        let name = canon.as_str();
        // 特化声明所在的作用域: 实参里的裸名在该作用域内书写, 与全称是同一实体。
        let scope = match canon.rsplit_once("::") {
            Some((p, _)) => p.to_string(),
            None => String::new(),
        };
        let norm = |spec_args: &[MangleType]| -> Vec<MangleType> {
            let q: Vec<MangleType> = spec_args
                .iter()
                .map(|a| self.qualify_bare(&scope, a))
                .collect();
            self.fill_default_args_for_matching(name, &self.fold_args(&q))
        };
        let req = norm(args);
        self.full_specs.iter().find(|full| {
            if full.name != name {
                return false;
            }
            let spec = norm(&full.specific_args);
            spec.len() == req.len()
                && spec
                    .iter()
                    .zip(req.iter())
                    .all(|(s, a)| type_key(s) == type_key(a))
        })
    }

    /// 把实参表里的**裸名**类型/常量补上声明作用域前缀 (`scope::name`), 使
    /// 「声明里写裸名」与「使用点写全称」归一到同一形态。只有 `is_known_in_scope` 为真
    /// (那个作用域里确实存在该类/模板/别名/具名常量) 才补, 基础类型 (`int` 等) 与已全称
    /// 的实参一律原样保留 —— 否则会把 `int` 误补成 `wi::int`、把 `A<int>` 折成 `wi::A<int>`。
    fn qualify_bare(&self, scope: &str, ty: &MangleType) -> MangleType {
        if scope.is_empty() {
            return ty.clone();
        }
        match ty {
            MangleType::Template { name, args } => {
                let qn = if name.contains("::") {
                    name.clone()
                } else {
                    let q = format!("{scope}::{name}");
                    if self.is_known_in_scope(&q) {
                        q
                    } else {
                        name.clone()
                    }
                };
                MangleType::Template {
                    name: qn,
                    args: args.iter().map(|a| self.qualify_bare(scope, a)).collect(),
                }
            },
            MangleType::Class(n) => {
                if n.contains("::") {
                    return ty.clone();
                }
                let q = format!("{scope}::{n}");
                if self.is_known_in_scope(&q) {
                    MangleType::Class(q)
                } else {
                    ty.clone()
                }
            },
            MangleType::Pointer { to_cv, to } => {
                MangleType::ptr_cv(*to_cv, Box::new(self.qualify_bare(scope, to)))
            },
            MangleType::Reference { to_cv, to } => {
                MangleType::lref_cv(*to_cv, Box::new(self.qualify_bare(scope, to)))
            },
            MangleType::RvalueReference { to_cv, to } => {
                MangleType::rref_cv(*to_cv, Box::new(self.qualify_bare(scope, to)))
            },
            MangleType::Array(t, n) => MangleType::Array(Box::new(self.qualify_bare(scope, t)), *n),
            MangleType::ArrayDyn(t, sz) => {
                MangleType::ArrayDyn(Box::new(self.qualify_bare(scope, t)), sz.clone())
            },
            MangleType::Qualified { cv, to } => {
                MangleType::qualified(*cv, Box::new(self.qualify_bare(scope, to)))
            },
            other => other.clone(),
        }
    }

    /// `scope::name` 是否指向本 TU 里一个真实存在的类模板/类/别名/具名常量。
    /// 用于 `qualify_bare` 的「只补已知实体」护栏, 避免误改基础类型或无关裸名。
    fn is_known_in_scope(&self, qn: &str) -> bool {
        self.qualified_const_value(qn).is_some()
            || self
                .class_decl_of_type(&MangleType::Class(qn.to_string()))
                .is_some()
            || self.type_aliases.contains_key(qn)
            || self.has_template_exact(qn)
            || self.partials.iter().any(|p| p.name == qn)
    }

    /// Find the best matching instantiation with priority:
    /// 1. Full specializations (exact match required)
    /// 2. Partial specializations (most specialized)
    /// 3. Primary template (fallback)
    pub fn get_best_match(&self, name: &str, args: &[MangleType]) -> BestMatchResult<'_> {
        // First try full spec
        if let Some(full) = self.find_full_spec(name, args) {
            return BestMatchResult::FullSpec(full);
        }

        // Then try partial specs
        if let Some(partial) = self.pick_partial(name, args) {
            return BestMatchResult::PartialSpec(Box::new(partial));
        }

        // Finally fallback to primary template
        if let Some(prim) = self.find(name) {
            return BestMatchResult::Primary(prim);
        }

        BestMatchResult::NotFound
    }

    // -----------------------------------------------------------------------
    // D204: 「书写形式的特化实参表」→ 已登记的特化身份
    //
    // 站点是 [basic.def.outside]/1 + [temp.expl.spec]: 类外成员定义交给 sema 的是
    // **原始书写文本** (`wi::int_traits<wi::hwi_with_prec>`), 而「这个 template-id
    // 是哪个类」的判据在注册表里, 且是**补齐默认实参之后**的实参表 ([temp.arg]/9,
    // D203/#16)。这两件事必须在此处一次做完 —— sema 侧只做分段与符号查找,
    // 不再复制一份身份算法。
    // -----------------------------------------------------------------------

    /// **书写形式**的实参表文本 (`wi::hwi_with_prec` / `false, true` / `T*, N`) ->
    /// 归一化后的 `MangleType` 实参表 (省略的尾部默认实参已补齐)。
    ///
    /// 解析走注册表自己解析**偏特化模式**的那一套 (`split_pattern_args` +
    /// `parse_pattern_arg`, D198): 它本来就要把**书写文本**比对到 token 流派生出来的
    /// 具体实参上, 键与 [`type_key`] 逐位同源 (`::` 摊平、内置多词类型折成键), 所以
    /// 这里得到的实参与使用点/注册点的实参在 [`find_full_spec`] 的比较口径下相等。
    ///
    /// `None` = 这段实参表表达不了 (数组、成员 `::type`、模板模板实参 —— D198 的
    /// 保守假阴性口径), 或者挂着**依赖实参** (模式形参 `Formal`): 后者是主模板/
    /// 偏特化自己的类外定义 (`fixed_wide_int_storage<N>::get_precision`,
    /// `gcc/wide-int.h:1405`), 归 parser 的 `PendingTemplateMember` 归属趟管,
    /// 不是一种特化身份。
    pub fn written_spec_args(&self, name: &str, args_text: &str) -> Option<Vec<MangleType>> {
        // 形参名表只用于让 `parse_pattern_arg` 认出**依赖**实参 (`Formal`)。
        // 主模板只有**前置声明**时它不登记进 `templates` —— 真源正是
        // `gcc/wide-int.h:427` 的 `template <typename T> struct int_traits;` (声明在
        // :427, 唯一的特化体在 :2061), 于是 `find` 落空。这里退回前置声明里带默认的
        // 形参名 (`fwd_class_templates.defaults`); 再退一步给空表, 后果是书写实参一律
        // 按**具体**解读 —— 而 [temp.expl.spec] 本来就要求类外定义指向的实参表完全
        // 具体, 依赖实参那种写法随后在 `get_best_match` 上落空 (NotFound) 并如实硬错,
        // 不会被静默接受。
        let params: Vec<String> = match self.find(name) {
            Some(td) => td.param_names.clone(),
            None => self
                .fwd_class_templates
                .get(short_name(name))
                .map(|f| f.defaults.iter().map(|(n, _)| n.clone()).collect())
                .unwrap_or_default(),
        };
        let mut args: Vec<MangleType> = Vec::new();
        for raw in split_pattern_args(args_text) {
            let text = normalize_written_arg_text(&raw);
            // 非类型字面量 (`true` / `false` / `4`) 不是类型, 走 pattern 通道。
            if let Some(v) = TemplateRegistry::parse_non_type_pattern(&text) {
                args.push(MangleType::NonType(v));
                continue;
            }
            // 其余一律交回**使用点同一个编码器** (token 流上的 `parse_mangle_type`)。
            //
            // 为什么不再先问 `parse_pattern_arg`: 那条通道是**偏特化模式匹配**用的
            // (它的 `Concrete(文本)` 表示「这里是一个类型名」, 末尾对带空白的书写
            // 如 `const base_t` 直接判否), 而这里要的是**身份编码**。旧写法
            // `pattern_arg_to_type(parse_pattern_arg(..))?` 把两件事绑在一起, 于是
            // 模式通道一拒, cv 限定实参 (`is_a_helper<const base_t *>`,
            // `gcc/rtl.h` 的 `is_a_helper <const gassign *>` 一族) 在注册/查找两侧
            // 统统编不出实参 —— 实测 `written_spec_args` 返回 `None`, 类外成员定义
            // 与被引用的实例双双落空 (台账 #57 那 18 只 TU 的共同首错)。
            let ty = crate::cpp::parser::parse_written_type_text(&text)?;
            // 依赖实参 (形参名) 没有类型可给: 与旧口径一致, 交回调用方如实拒绝
            // ([temp.expl.spec] 本来就要求类外定义指向的实参表完全具体)。判据用
            // `type_mentions_name` 这一条真源, 而不是模式通道的 `Formal` 形状。
            if type_mentions_name(&ty, &params) {
                return None;
            }
            args.push(ty);
        }
        if !self.template_args_are_materializable(name, &args) {
            return None;
        }
        Some(self.normalize_template_id(name, &args))
    }

    /// 类外成员定义的限定名 (`wi::int_traits<wi::hwi_with_prec>`) 指向的**已登记
    /// 显式特化**的实例类名; 没有这样的特化时 `None`。
    ///
    /// 只认**显式特化** (全特化, 或实参全具体的偏特化), 绝不退到主模板: 不带
    /// `template<>` 头把成员定义写成 `Ns::Tpl<args>::m` 时, C++ 只允许它是某个
    /// **已声明**显式特化的成员定义 ([temp.expl.spec]/1)。退到主模板会把非法程序
    /// 静默接受 (g++ 对 `wi::traits<int>::get` 报 `specializing member ... requires
    /// 'template<>' syntax`), 并发出一个 g++ 不存在的符号 —— 那正是「宽松解析类限定符」
    /// 这个诱人错法的后果, 故此处用 `get_best_match` 的结果**如实拒绝** Primary/NotFound。
    ///
    /// 名字来源与 [`Self::instance_class_name`] /
    /// `instantiated_class_name` 一致 (缓存里的登记名优先, 公式名兜底), 因此类外定义
    /// 与使用点 (`wi::int_traits<wi::hwi_with_prec>::get_precision (h)`) 必然落在
    /// **同一个**类实体上。
    pub fn explicit_spec_class_name(&self, name: &str, args_text: &str) -> Option<String> {
        let args = self.written_spec_args(name, args_text)?;
        if args.is_empty() {
            // `Tpl<>` 是零参全特化的写法, 但它不是一个 template-id 限定符
            // (`take_template_args_if_followed_by_scope` 已排除这一形); 交回旧路径。
            return None;
        }
        let canon = self.canonical_name(name);
        let norm = self.normalize_template_id(&canon, &args);
        match self.get_best_match(&canon, &norm) {
            BestMatchResult::FullSpec(_) | BestMatchResult::PartialSpec(_) => {},
            BestMatchResult::Primary(_) | BestMatchResult::NotFound => return None,
        }
        Some(
            self.instance_class_name(&canon, &norm)
                .unwrap_or_else(|| instantiated_class_name(&canon, &norm)),
        )
    }
}

/// [`PatternArg`] 段 -> 与 token 流派生实参同口径的 `MangleType`。
///
/// 与 [`pattern_arg_pseudo`] 的分工: 那个函数给的是**与主模板形参下标对齐**的伪实参
/// (代入默认式用, `Ptr`/`Ref`/`Spec` 只能给 `Auto` 占位再拒绝); 这里要的是**真实身份**,
/// 所以递归将 `Ptr`/`Ref`/`Spec` 塑成 `Pointer`/`Reference`/`Template`, 与
/// `parse_template_arg` 在使用点产出的形状逐位相同 (`type_key` 也必然相同:
/// `Pointer` -> `p_<k>`、`Template` -> `t_<flat>_<k>...`)。
/// `Formal` (依赖实参) 在这里**没有**类型可给 —— 返回 `None`, 由调用方如实拒绝。
fn pattern_arg_to_type(p: &PatternArg) -> Option<MangleType> {
    match p {
        PatternArg::Formal(_) => None,
        PatternArg::Concrete(k) => Some(MangleType::Class(k.clone())),
        PatternArg::Const(v) => Some(MangleType::NonType(*v)),
        PatternArg::Ptr(inner) => Some(MangleType::ptr(Box::new(pattern_arg_to_type(inner)?))),
        PatternArg::Ref(inner) => Some(MangleType::lref(Box::new(pattern_arg_to_type(inner)?))),
        // D311: 与 `Ref` 各自一格, 这里也必须塑成**右值引用**类型 —— 塑回 `lref`
        // 就等于把 `vector<T&>` 与 `vector<T&&>` 两条偏特化的实参身份重新合并,
        // 正是本变体要消灭的那一塌。
        PatternArg::RvalueRef(inner) => {
            Some(MangleType::rref(Box::new(pattern_arg_to_type(inner)?)))
        },
        PatternArg::Cv { cv, to } => {
            Some(MangleType::qualified(*cv, Box::new(pattern_arg_to_type(to)?)))
        },
        PatternArg::Spec { primary, args } => Some(MangleType::Template {
            name: primary.clone(),
            args: args
                .iter()
                .map(pattern_arg_to_type)
                .collect::<Option<Vec<_>>>()?,
        }),
        // D334: 包展开段本身依赖实参, 给不出确定的类型; 它只在 `pick_partial`
        // 的匹配处有语义 (吸收剩余实参), 不该被塑成任何 `MangleType`。
        PatternArg::Pack(_) => None,
    }
}

impl TemplateRegistry {
    /// 将全特化体展开成一个具名类声明.
    ///
    /// 只重命名 (主模板名 -> 实例名), 基类 / 全部成员 / 访问级别原样搬运:
    /// 特化体就是一个完整的类, 不存在“从主模板继承布局”这回事.
    ///
    /// D616: 成员头上的 `class` 字段也要跟着改名 —— 它是**成员体书写点**那一层
    /// ([basic.lookup.qual]/1), 与实例类是同一个实体。留着特化的书写名时, 走查
    /// (`q_decl`) 与 sema 都会把包围类认成 `tr` (已不存在的名字), 裸成员模板名
    /// 因此补不到实例那一层 (`{实例}::Box`)。主模板实例化 (`substitute_decl`) 本来
    /// 就重建成员并换名, 这里补的是全特化这条**浅拷贝**路。
    fn full_class_to_decl(&self, class: &ClassDecl, inst_name: &str) -> CppDecl {
        let mut out = class.clone();
        let written = out.name.clone();
        out.name = inst_name.to_string();
        if written != inst_name {
            fn retag(d: &mut CppDecl, written: &str, inst: &str) {
                match d {
                    CppDecl::MemberFn { class, .. }
                    | CppDecl::Ctor { class, .. }
                    | CppDecl::Dtor { class, .. } => {
                        if class == written {
                            *class = inst.to_string();
                        }
                    },
                    CppDecl::OperatorFn { class: Some(c), .. } if *c == written => {
                        *c = inst.to_string();
                    },
                    CppDecl::Template { decl, .. } => retag(decl, written, inst),
                    _ => {},
                }
            }
            for m in out.members.iter_mut() {
                retag(m, &written, inst_name);
            }
        }
        CppDecl::Class(out)
    }
}

/// 判断 pattern 文本是否是形参名 (通配符)
fn is_param_name(pat: &str, param_names: &[String]) -> bool {
    param_names.iter().any(|p| p == pat)
}

impl TemplateRegistry {
    fn is_param_name_internal(pat: &str, param_names: &[String]) -> bool {
        is_param_name(pat, param_names)
    }

    /// Parse non-type pattern key from string.
    /// Accepts true/false and decimal/hex integers;
    /// returns None for non-NonType text.
    ///
    /// 数字部分走 [`crate::cpp::const_text::parse_integer_literal_text`] 真源（多基数 /
    /// `0b`/`0o` / C++14 `'` 分隔符 / u·l 后缀）; 旧实现只认 `0x` 与十进制, 使
    /// `Tpl<0b101>` / `Tpl<1'000>` 这类实参匹配不上已有实例。
    pub fn parse_non_type_pattern(s: &str) -> Option<i64> {
        match s {
            "true" => return Some(1),
            "false" => return Some(0),
            _ => {},
        }
        if let Some(num) = s.strip_prefix('n') {
            if let Ok(v) = num.parse::<i64>() {
                return Some(v);
            }
        }
        crate::cpp::const_text::parse_integer_literal_text(s).map(|v| v as i64)
    }

    /// 登记一个**普通** (非模板) 类的编译期常量与基类链, 连带它的嵌套类。
    ///
    /// `prefix` 是外层命名空间/类的限定前缀 (可为空)。同时以**完整限定名**与
    /// **剥掉前缀的末段名**两个键登记: 基类子句和 `Cls::value` 里的写法可能带
    /// `std::` 也可能不带 (取决于使用点的 `using`/重开声明), 末段冲突时保留先
    /// 登记者 —— 完整限定键始终优先命中, 不会误读。
    pub fn index_plain_class(&mut self, prefix: &str, c: &crate::cpp::parser::ClassDecl) {
        self.index_plain_class_rec(prefix, c, false);
    }

    /// [`Self::index_plain_class`] 的递归实现; `is_nested` 标记「外层是一个**类**而不
    /// 是命名空间」。D204 的裸名前缀表只登记命名空间作用域的类型名: 嵌套类的裸名
    /// (`Outer::Inner` 的 `Inner`) 在不同包围类之间天然重名, 把 `Inner` 归一成
    /// `Outer::Inner` 会把另一个包围类里的同名嵌套类顶掉 ([basic.lookup.classref]),
    /// 那正是「宁可如实歧义, 也不猜一个身份」的那一侧。
    fn index_plain_class_rec(
        &mut self,
        prefix: &str,
        c: &crate::cpp::parser::ClassDecl,
        is_nested: bool,
    ) {
        let info = plain_class_info(c);
        let qualified = if prefix.is_empty() {
            c.name.clone()
        } else {
            format!("{}::{}", prefix, c.name)
        };
        // D595: 这一级作用域引入的具名常量另记一份 (枚举量 + 静态常量), 口径与 `info.consts`
        // 同源。嵌套类的成员初值按 [basic.lookup.unqual]/1 要沿词法外层向上找, 找的正是这张表。
        // 两个键形与 `plain_classes` 同规 (限定名 + 末段短名): 使用点可能写 `ns::O::B`
        // 也可能在 ns 内只写 `O::B`。
        self.index_scope_consts(&qualified, &c.members);
        if !c.name.is_empty() {
            self.index_scope_consts(&c.name, &c.members);
        }
        // D595: 外层链在**这里**记下 (只有这里同时拿着 `prefix` 与类名), 短名键与限定键各一份。
        {
            let chain = outer_chain_of_written(prefix);
            for key in [qualified.clone(), c.name.clone()] {
                self.class_outer_scopes
                    .entry(key)
                    .or_insert_with(|| chain.clone());
            }
        }
        // D619: 短名 → 本 TU 里这个短名对应的**完整书写链** (顶层类记的是短名自己)。
        // 只增不改 + 同链去重: 同一枚类被重 include 或重复声明不产生第二票。
        {
            let chains = self.class_scope_chains.entry(c.name.clone()).or_default();
            if !chains.contains(&qualified) {
                chains.push(qualified.clone());
            }
        }
        // D204: 记下这个裸名出现过的前缀 (幂等: 头文件重 include 不产生新前缀)。
        if !is_nested {
            self.note_type_name_prefix(&c.name, prefix);
        }
        for key in [qualified.clone(), c.name.clone()] {
            // 末段名只在尚未登记时写入: 同一个短名在不同命名空间里属于两个类,
            // 先登记者赢 (完整限定键仍然准确命中, 回退键只是便利)。
            self.plain_classes
                .entry(key)
                .or_insert_with(|| info.clone());
        }
        // D235: 成员 typedef 按**限定名**记账 (`Owner::member` → 目标)。
        // 两个键形与 `plain_classes` 同规 (`qualified` 与 `c.name`): 使用点可能写成
        // 全限定 (`ns::va_heap::default_layout`), 也可能只写包围类的短名
        // (`va_heap::default_layout`) —— 短名键在跨命名空间同名时会先登记者赢,
        // 但那两个类是同一个 `Owner::member` 的两种书写, 判据与上面一致。
        for m in &c.members {
            if let CppDecl::Typedef { name, target, .. } = m {
                for key in [
                    format!("{}::{}", qualified, name),
                    format!("{}::{}", c.name, name),
                ] {
                    self.member_typedefs
                        .entry(key)
                        .or_insert_with(|| target.clone());
                }
            }
        }
        for m in &c.members {
            if let CppDecl::Class(inner) = m {
                self.index_plain_class_rec(&qualified, inner, true);
            }
        }
    }

    /// D595: 登记**一级作用域**直接引入的编译期常量 (枚举量 + 可折的静态常量)。
    ///
    /// `scope` 是书写形态的作用域名 (`""` = 全局)。取值口径与类体**完全同一** ——
    /// 都走 [`collect_class_consts`], 所以「类里的 `enum`」与「命名空间里的 `enum`」
    /// 不会拿到两套规则 (那正是本站量到的分裂: 命名空间那一形靠书写名碰巧相等而绿,
    /// 类那一形红)。表只增不改 (同名先到者赢): 同一级作用域里同名常量本就是重定义。
    pub fn index_scope_consts(&mut self, scope: &str, decls: &[CppDecl]) {
        // D603: **枚名自己也是一级作用域** ([basic.lookup.qual]/1: `E::v` 里的 `E` 是
        // 枚举名, 未带 scoped 的枚同样能这样写)。上面那次收集把枚量记在**声明它的那一级**
        // 作用域键上 (`""` / `ns` / `A`), 于是 `E14::zz` 这一拼写在表里根本没有那一格 ——
        // 结果不是报错而是实参停在「一个名字」上: 实例按名建键, 实例体里 `char buf[V]`
        // 的边界折不出, 字段退化成 1 字节 (实测 `sizeof(Box<(int) E14::zz>)` 读 1 / g++ 4,
        // 静默坏布局)。取值口径**不另立**: 仍走 `collect_class_consts` 那一份枚举规则。
        // 键只写**限定形态** (`scope::E`, 全局时即 `E`): 给成员枚也挂一枚短名键, 就是把
        // 「两个类各有一枚同名 `enum E`」并进同一格 —— 那是静默错值, 不是回退。
        for m in decls {
            if let CppDecl::Enum { name, .. } = m {
                if name.is_empty() {
                    continue;
                }
                let key = if scope.is_empty() {
                    name.clone()
                } else {
                    format!("{scope}::{name}")
                };
                let chains = self
                    .enum_types
                    .entry(short_name(name).to_string())
                    .or_default();
                if !chains.contains(&key) {
                    chains.push(key.clone());
                }
                self.note_const_scope(name, scope);
                let mut own: Vec<(String, i64)> = Vec::new();
                collect_class_consts(std::slice::from_ref(m), &mut own);
                Self::merge(&mut self.scope_consts, key, own);
            }
        }
        let mut v: Vec<(String, i64)> = Vec::new();
        collect_class_consts(decls, &mut v);
        Self::merge(&mut self.scope_consts, scope.to_string(), v);
    }

    /// [`Self::scope_consts`] 的唯一写入口: 表只增不改 (同一级作用域里同名常量本就是重定义,
    /// 先到者赢)。
    fn merge(
        table: &mut std::collections::HashMap<String, Vec<(String, i64)>>,
        key: String,
        vals: Vec<(String, i64)>,
    ) {
        if vals.is_empty() {
            return;
        }
        let e = table.entry(key).or_default();
        for (n, val) in vals {
            if !e.iter().any(|(x, _)| *x == n) {
                e.push((n, val));
            }
        }
    }

    /// D595: 一级作用域里的具名常量 ([`Self::scope_consts`] 的唯一读者)。
    fn scope_const(&self, scope: &str, name: &str) -> Option<i64> {
        self.scope_consts
            .get(scope)?
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| *v)
    }

    /// D595: 限定名 `Scope::name` 是不是一个**具名常量**。四条「不许猜」:
    ///  * 这个名字自己就是一个类型 (嵌套类 / typedef / using 别名) ⇒ 它是类型实参, 不动;
    ///  * 作用域这一级注册表里根本没有 ⇒ 不动 (命名空间作用域的枚举量在 `scope_consts` 里,
    ///    类作用域的在 `index_plain_class_rec` 记的那两份键里);
    ///  * 只按**书写的那一级**作用域问, 短名回退的口径与 [`Self::plain_classes`] 逐字相同
    ///    (限定键优先命中, 短名键先登记者赢) —— 不在别的类里找同名常量, 那是静默错值。
    /// D610 补第四条: 书写的作用域是**相对拼写** (`E14::z`, 省掉了属主 `A`) 时, 只有
    /// 全 TU 里这枚枚名**唯一对应一个属主作用域**才敢补那一段; 两枚及以上一律不动。
    fn qualified_const_value(&self, name: &str) -> Option<i64> {
        let (scope, member) = name.rsplit_once("::")?;
        if scope.is_empty() || member.is_empty() || name.contains(' ') {
            return None;
        }
        if self
            .class_decl_of_type(&MangleType::Class(name.to_string()))
            .is_some()
            || self.type_aliases.contains_key(name)
            || self.member_typedefs.contains_key(name)
        {
            return None;
        }
        // D610: 裸限定符的歧义先判, 再谈取值。两枚同名枚 (全局 + 类里, 或两类各一枚) 时
        // 连「按书写名命中全局那一格」也不许做 —— 书写点的词法作用域才是判据, 而注册表手上没有它。
        let bare_prefix_count = if scope.contains("::") {
            0
        } else {
            self.const_scope_prefixes
                .get(scope)
                .map(|v| v.len())
                .unwrap_or(0)
        };
        if bare_prefix_count > 1 {
            return None;
        }
        self.scope_const(scope, member)
            .or_else(|| self.scope_const(short_name(scope), member))
            .or_else(|| {
                // 前三问都落在「书写的那一级」上, 相对拼写在那里根本没有键 (键是限定形态);
                // 这一问补的只是**作用域那一段**, 取值仍走同一座 `scope_const`。
                if bare_prefix_count != 1 || scope.contains("::") {
                    return None;
                }
                let prefix = &self.const_scope_prefixes[scope][0];
                if prefix.is_empty() {
                    return None;
                }
                self.scope_const(&format!("{prefix}::{scope}"), member)
            })
    }

    /// D595: 类 `class_name` 的**词法外层作用域链** (由内到外, 不含自己, 末尾恒为全局 `""`)。
    ///
    /// 三个名字来源按「谁手里有事实」排序, 不猜:
    ///  * 实例名 → [`Self::instance_identity`] (它记的就是「生成它的那枚主模板书写名」,
    ///    与实例键、实例类名同一份) ⇒ `__dcc_template_O__I_int` 回 `O::I`;
    ///  * 普通类名 → [`Self::class_outer_scopes`] (建表处直接记下的那一份, 短名与限定名两键);
    ///  * 都不认识 → 只给全局作用域 (链路最短、不会安错外层)。
    ///
    /// D616: 实例的登记名**本身可能还是「实例名::成员名」形** —— 实例体的成员模板
    /// (`__dcc_template_n_tr_int::Box`) 与链上实例 (`note_chain_instance_identity`) 都这样
    /// 记账。它的外段是一枚**实例**, 文本上没有词法作用域: 直接 `outer_chain_of_written`
    /// 只会交回那枚实例名本身与全局, 词法外层的 `n::Shadow` 一格就丢了 (实测特化体内
    /// `Box<Shadow::v>::got` 读全局的 1 / g++ 3)。外段是实例时沿身份继续上行, 直到
    /// 外层落到**声明名** (`n::tr`) 再由书写展开 —— 链的终点必须是真实的词法作用域。
    fn const_scope_chain(&self, class_name: &str) -> Vec<String> {
        if let Some(name) = self.declared_scope_path(class_name) {
            return outer_chain_of_written(&name);
        }
        if let Some(chain) = self
            .class_outer_scopes
            .get(class_name)
            .or_else(|| self.class_outer_scopes.get(short_name(class_name)))
        {
            return chain.clone();
        }
        outer_chain_of_written(class_name)
    }

    /// D616: 实例名回到**声明名**的那一段身份上行 —— 与 [`Self::const_scope_chain`]
    /// 同一份账 (`instance_identity`), 交回的终点是真实词法作用域里的书写名
    /// (`__dcc_template_n_tr_int` → `n::tr`, `__dcc_template_A_B_int` → `A::B`)。
    ///
    /// 书写点 (native 侧 `QScope.path`) 要的正是这一段: 实例体是**主模板体**的
    /// 复制, 它的相对限定符书写在**主模板声明处**那一层, 而不是实例合成名那一层
    /// (合成名在文本上没有词法作用域)。交回 `None` = 本 TU 没有这枚实例的身份
    /// ⇒ 书写点未知, 调用侧不许折 (旧口径: 只做拼写补全)。
    pub fn declared_scope_path(&self, inst_name: &str) -> Option<String> {
        let (primary, _) = self.instance_identity.get(inst_name)?;
        Some(self.resolve_instance_prefixes(primary, 0))
    }

    /// D617: 登记名里的**实例前缀**沿身份账逐段换成声明名。
    ///
    /// 链尾实例的身份登记名本身就是「属主实例::短名」形 ([`Self::note_chain_instance_identity`]:
    /// `__dcc_template_n_tr_int_Box_n2::Inner`), 只剥一层 (`D616` 的循环) 会停下给
    /// `__dcc_template_n_tr_int::Box::Inner` —— 合成名被当成词法作用域, 书写点走查
    /// ([`Self::const_written_at_scope`]) 与 [`Self::member_template_home`] 拿它查 `n::Shadow`
    /// 自然落空 (实测 `d7j` 读全局的 1 / g++ 3)。这里把每一枚能在身份表里认出的前缀
    /// (不止最外层那一段) 都换掉, 直到路径上只剩真实书写名。
    fn resolve_instance_prefixes(&self, name: &str, depth: u32) -> String {
        const MAX_IDENTITY_DEPTH: u32 = 16;
        if depth >= MAX_IDENTITY_DEPTH {
            return name.to_string();
        }
        let parts: Vec<&str> = name.split("::").collect();
        // 最长前缀优先: 整串也可能是身份表里的键 (实例名直接作 primary 的形)。
        for k in (1..=parts.len()).rev() {
            let prefix = parts[..k].join("::");
            let Some((primary, _)) = self.instance_identity.get(&prefix) else {
                continue;
            };
            let head = self.resolve_instance_prefixes(primary, depth + 1);
            return if k == parts.len() {
                head
            } else {
                format!("{}::{}", head, parts[k..].join("::"))
            };
        }
        name.to_string()
    }

    /// D611 [basic.lookup.qual]/4: 把一枚**相对拼写的限定符**按**包围作用域链**由内到外解析,
    /// 第一枚命中即答案 —— 遮蔽关系是「使用点在哪一层」的事实, 不是「本 TU 里有几枚同名枚」的事实。
    ///
    /// 存在的理由: 读取口 (`Sema::scoped_enumerator_value`) 原先把限定符剥到末段再
    /// 「全局按名扫 + 候选唯一即放行」, 而成员枚的登记名带类前缀 (`A::Shadow`) 在那张表里
    /// **压根不是候选** ⇒ 外层同名枚成了唯一候选 (实测 `Box<Shadow::v>::got` 读 1 / g++ 9,
    /// 而 `char buf[N]` 跟着坏)。取值口径不另立: 仍只问 [`Self::scope_const`] 那一张
    /// `scope_consts` (`D603` ③ 给每枚具名枚举挂的限定形态键)。
    ///
    /// 只在「限定符是**单段**」时开火: 书写里已经给出多段 (`A::Shadow::v`) 就不是相对拼写,
    /// 拿使用点的链去重解它是**另一条**静默错值的路 (与 `D208` 给 `resolve_bare_nttp_name`
    /// 立的护栏同一条理由)。链走不到就交回 `None`, 调用侧的既有回退一字不动。
    pub fn const_in_owner_chain(
        &self,
        class_name: &str,
        qualifier: &str,
        member: &str,
    ) -> Option<i64> {
        if class_name.is_empty()
            || qualifier.is_empty()
            || member.is_empty()
            || qualifier.contains("::")
        {
            return None;
        }
        for scope in self.const_scope_chain(class_name) {
            let key = if scope.is_empty() {
                qualifier.to_string()
            } else {
                format!("{scope}::{qualifier}")
            };
            if let Some(v) = self.scope_const(&key, member) {
                return Some(v);
            }
        }
        None
    }

    /// D613 [basic.lookup.qual]/1 + [basic.lookup.classref]: 一枚写在类 `writer` 体内的
    /// **相对拼写的 template-id 名** (`Box` / `Inner::Box`) 的唯一归属, 答案就是注册表认得的
    /// 那条**登记名** (`A::Box` / `A::Inner::Box`); 答不出交回 `None` = 原样保留书写。
    ///
    /// 搜索次序 = 标准给非限定名的次序, 一层一格, 不猜:
    ///  * 由内到外走 `writer` 的**词法外层链** (复用 [`Self::const_scope_chain`], 末尾恒为全局),
    ///    因为类体的名字先在包围类那一层找;
    ///  * 每一层先问这一层自己 (`{层}::{书写}` 在不在模板表里), 再按**直接基类逐层**问下去
    ///    ([basic.lookup.classref]: 类体内的非限定名沿基类链可见) —— 见 [`Self::member_home_in_layer`];
    ///  * 全局那一层给出的就是书写本身 ⇒ 对调用方等于「没改」。
    ///
    /// 判据只新增一条事实的使用方式: 「这一格在不在模板表里」按**登记名**问 `self.templates`,
    /// 与 `register_with_prefix` 推进表的那一份同源 —— 不新铸第四张表。
    ///
    /// 为什么必须由**书写点**决定而不是由 TU 唯一性决定 (`z1`/`v4` 实测): 两枚同名成员模板分属
    /// `A` 与 `C` 时, [`Self::canonical_name`] 的「前缀集合 size>1 ⇒ 不猜」必然落空 ⇒ 整本 TU 红
    /// (`D612` 收掉的那一族); 而书写只给出 `Box` 时, 「哪一枚」的事实**只长在书写点那一层**。
    /// `D612` 把书写**给出**的那一段送到注册表, 本站补的是书写**没给出**的那一段,
    /// 两者合起来才是 [temp.names]/4 那句「template-id 的名字是整个 qualified-id」。
    pub fn member_template_home(&self, writer: &str, written: &str) -> Option<String> {
        if writer.is_empty()
            || written.is_empty()
            || written.contains(' ')
            || is_instance_class_name(written)
        {
            return None;
        }
        if let Some(hit) = self.member_home_in_layer(writer, written) {
            return Some(hit);
        }
        // D615: `writer` 是**书写短名**, 而登记名带完整链 (`A::Inner::Box` / `n::B::Box`)。
        // 嵌套类与命名空间里的类因此在上一问里查不到自己那一层 —— 候选层由
        // `class_outer_scopes` 的键给出 (键就是登记时那个限定名, 不另铸一张表);
        // 多于一层同时命中就是 `D612`/`D208` 那类真歧义 ⇒ 不猜。
        let mut owners: Vec<&String> = self
            .class_outer_scopes
            .keys()
            .filter(|k| k.as_str() != writer && k.ends_with(&format!("::{writer}")))
            .collect();
        owners.sort();
        let mut hits: Vec<String> = Vec::new();
        for owner in owners {
            if let Some(hit) = self.member_home_in_layer(owner, written) {
                if !hits.contains(&hit) {
                    hits.push(hit);
                }
            }
        }
        if hits.len() == 1 {
            return hits.pop();
        }
        if hits.len() > 1 {
            return None;
        }
        for layer in self.const_scope_chain(writer) {
            if let Some(hit) = self.member_home_in_layer(&layer, written) {
                return Some(hit);
            }
        }
        None
    }

    /// D613: `written` 这一枚相对拼写在**一层作用域**里的归属 —— 先问这一层自己, 再按
    /// 直接基类逐层 (BFS) 问。同一层里两枚基类各自命中 ⇒ 标准说的真歧义,
    /// 交回 `None` 而不是按声明顺序抢一枚 (与 `D208`/`D268` 同一条护栏)。
    fn member_home_in_layer(&self, layer: &str, written: &str) -> Option<String> {
        if layer.is_empty() {
            // 全局层: 书写本身。命中就等于「不用改」, 调用方按同串处理。
            return self
                .has_template_exact(written)
                .then(|| written.to_string());
        }
        let direct = format!("{layer}::{written}");
        if self.has_template_exact(&direct) {
            return Some(direct);
        }
        let mut frontier = self.direct_base_names(layer);
        for _ in 0..MAX_FOLD_DEPTH {
            if frontier.is_empty() {
                return None;
            }
            let mut hits: Vec<String> = Vec::new();
            let mut next: Vec<String> = Vec::new();
            for b in frontier {
                let cand = format!("{b}::{written}");
                if self.has_template_exact(&cand) && !hits.contains(&cand) {
                    hits.push(cand);
                }
                for nb in self.direct_base_names(&b) {
                    if !next.contains(&nb) {
                        next.push(nb);
                    }
                }
            }
            if hits.len() == 1 {
                return hits.pop();
            }
            if hits.len() > 1 {
                return None;
            }
            frontier = next;
        }
        None
    }

    /// D615: 裸名 `written` 是否是**某个类**的成员模板 —— 模板表里有一条登记名
    /// `<类>::written`, 且 `<类>` 这一前缀确实指一个类而不指命名空间。
    ///
    /// 存在的理由只有一个: [`Self::member_template_home`] 答不出归属时, 走查要能分清
    /// 两种「答不出」——
    ///   * 这枚名字根本不是成员模板 (命名空间作用域里那枚模板写了裸名, 例如
    ///     `namespace n { struct B { int f(){ return W<int>::v; } }; }` 里的 `W`):
    ///     [`Self::canonical_name`] 的「唯一非空前缀 ⇒ 归一」必须继续服务它;
    ///   * 它是**别人类里**那枚成员模板 (实测 `w3`: `B::f` 里写 `Box<4>`, `Box` 属于
    ///     `A`): 这时按 TU 唯一性归一到 `A::Box` 就是静默错值 ([basic.lookup.unqual]/7
    ///     的查找链根本不经过 `A`)。
    /// 判据只看「登记名 + 前缀是不是类」, 不含任何「应该归到哪一枚」的猜测。
    ///
    /// 形参名 (`formal_param_names`) 一律答 `false`: 依赖名代表的类要等代换才知道,
    /// 把它当成「某个类的成员」就是 `D204`/`D208` 同一条「宁可失败, 也不钉死」。
    pub fn bare_name_is_member_template_of_a_class(&self, written: &str) -> bool {
        if written.is_empty() || written.contains("::") || written.contains(' ') {
            return false;
        }
        if self.formal_param_names.contains(written) {
            return false;
        }
        let suffix = format!("::{written}");
        self.template_short_name_indices
            .get(written)
            .into_iter()
            .flatten()
            .any(|&i| {
                self.templates[i]
                    .name
                    .strip_suffix(&suffix)
                    .is_some_and(|owner| self.prefix_names_a_class(owner))
            })
    }

    /// D615: `prefix` 这条登记前缀是否指一个**类**。三种类体都算: 普通类
    /// (`class_outer_scopes` 只在 `index_plain_class_rec` 里填, 限定名与末段名两个键)、
    /// 类模板 (模板表里同名且体是 `Class`)、偏特化 / 显式特化的类体 (两张特化表)。
    /// 命名空间前缀在这三处都不会命中 —— 那正是「裸名归一到命名空间」要保护的一侧。
    fn prefix_names_a_class(&self, prefix: &str) -> bool {
        !prefix.is_empty()
            && (self.class_outer_scopes.contains_key(prefix)
                || self
                    .template_indices(prefix)
                    .iter()
                    .any(|&i| matches!(self.templates[i].decl, CppDecl::Class(_)))
                || self.partials.iter().any(|p| p.name == prefix)
                || self.full_specs.iter().any(|f| f.name == prefix))
    }

    /// D613: `class_name` 的**直接基类**名 —— 复用 `D495` 那一座 [`Self::class_identity`],
    /// 不在这里再抄一份基类表。
    fn direct_base_names(&self, class_name: &str) -> Vec<String> {
        self.class_identity(&MangleType::Class(class_name.to_string()), 0)
            .map(|(_, bases)| bases)
            .unwrap_or_default()
    }

    /// D613/D616 [basic.lookup.qual]/1 + [temp.arg.nontype]: 一枚**相对拼写的限定实参**
    /// (`Shadow::v`) 在**书写点那一层**的值; 答不出 ⇒ `None`, 书写原样保留。
    ///
    /// `scope` 是书写点的**完整词法路径** (`""` = 全局, `"n"` = 命名空间,
    /// `"n::A::Inner"` = 嵌套类体), 由声明层走查 ([`crate::cpp::native`] 的
    /// `qualify_relative_spellings`) 逐层拼出来, 不是猜的。`D613` 起这一问的起点只有
    /// 包围类; `D616` 把**命名空间那一层**也带了进来 —— 命名空间 / 全局写下的相对限定符
    /// 原先根本没有起点 (走查只带类名), 只能靠读取口按**属主链**回退, 而书写点与属主
    /// 不同层时那就是静默错值 (实测 `n::tr<int>::Box<Shadow::v>::got` 写在全局读 3 /
    /// g++ 1; 同一 TU 里 namespace 内的同形书写又要读 3 —— 两处各得其所, 且不许
    /// 合成同一枚实例, 这就是 [temp.type]/1 「值才是身份」)。
    ///
    /// 为什么交回的是**值**而不是补全后的拼写: 拼写补全只能盖住「书写点那一层有归属」的那一半,
    /// 而 `Shadow::v` 写在 `D` 里、模板却是 `A::Box` 时 (实测夹具 `qualified_from_other_scope`
    /// 那一行), 补全后仍是那枚**歧义裸名** `Shadow::v` ⇒ 读取口按**属主链**回退 (`D611` 立的)
    /// 会答出 `A::Shadow` 的 9, 而正解是书写点 `D` 那一层的 1。把答案在书写点当场折成
    /// `NonType`, 三个消费点 (实例键 / 实例类名 / 布局) 与读取口读到的就是同一个数,
    /// 「按属主链猜那一层」这条回退根本没有机会开火 —— 正是 `D611` 那句
    /// 「必须让答案长在节点上」在**这一块事实上**的兑现。
    ///
    /// 与 `D611` 那一问 ([`Self::const_in_owner_chain`]) 的区别**只有链的起点**: 那一问从实例的
    /// **属主**出发 (读取口手上只有属主), 这一问从**书写点**出发 —— 遮蔽关系是「谁写的」的事实。
    /// 实测 `v4_nested_owner`: `A` 里写 `Inner::Box<Shadow::v>::got`, `A` 与 `Inner` 各一枚
    /// `Shadow` ⇒ g++ 9 (从 `A` 出发) / 从属主 `Inner` 出发只能 5。取值仍只问同一座
    /// [`Self::scope_const`], 一格的口径不分叉。
    ///
    /// 只在限定符是**单段**时开火: 书写已给出多段 (`A::Shadow::v`) 就不是相对拼写,
    /// 拿书写点的链重解它是另一条静默错值的路 (`D208` 给 `resolve_bare_nttp_name` 立的
    /// 同一条护栏)。
    pub fn const_written_at_scope(&self, scope: &str, written: &str) -> Option<i64> {
        let (qual, member) = written.rsplit_once("::")?;
        if qual.is_empty() || member.is_empty() || qual.contains("::") || written.contains(' ') {
            return None;
        }
        // 「这一串其实是个类型名」时必须不动 —— 三条问话与 [`Self::qualified_const_value`]
        // 逐字同源 (D595 的四条不许猜), 否则 `Base::Node` 这种**类型**实参会被当成
        // `Base::Node` 这枚常量, 折成一个数 ⇒ 同一个特化两枚实体 (D170 红线)。
        if self
            .class_decl_of_type(&MangleType::Class(written.to_string()))
            .is_some()
            || self.type_aliases.contains_key(written)
            || self.member_typedefs.contains_key(written)
        {
            return None;
        }
        // 书写点的链 = 自己 + 词法外层 (末尾恒为全局 `""`)。路径已经写全了嵌套关系,
        // 不再问 `class_outer_scopes`: 那张表的**短名键**在跨命名空间同名时会指错外层
        // (先登记者赢), 拿它当书写点的链是又一次猜。
        let mut layers: Vec<String> = vec![scope.to_string()];
        layers.extend(outer_chain_of_written(scope));
        for layer in layers {
            let key = if layer.is_empty() {
                qual.to_string()
            } else {
                format!("{layer}::{qual}")
            };
            if let Some(v) = self.scope_const(&key, member) {
                return Some(v);
            }
        }
        None
    }

    /// 记下一个**命名空间作用域类型名** (类 / typedef / using) 的书写裸名与它所在的
    /// 前缀。同前缀重复登记 = 头文件重 include, 幂等。见 [`Self::type_name_prefixes`]。
    fn note_type_name_prefix(&mut self, bare: &str, prefix: &str) {
        if bare.is_empty() || bare.contains("::") {
            return;
        }
        // D440: 一个名字的登记作用域**不可能以它自己结尾** —— C++ 禁止成员与所在
        // 类同名, 命名空间也不可能包含自己。类模板体的嵌套模板收集会把模板自身当作
        // 外层作用域再下降一次 (`collect_templates_from_decl` 的 Template 臂传入
        // `ns_prefix::类名`), 于是出现了 `alloc` 的前缀被记成 `alloc`、
        // `vector` 的前缀被记成 `std::vector` 这种自指条目。前者让
        // [`Self::canonical_type_arg_name`] 把裸模板名归一成 `alloc::alloc`
        // (模板模板默认实参 `template<...> class A = alloc` 代入后建出
        // `__dcc_template_alloc_alloc_*` 这种从未定义的实例), 后者把唯一前缀
        // (`std`) 打成歧义、令 D204 的归一静默失效。自指条目一律不记: 它是递归
        // 形状的副产物, 不对应任何真实的词法作用域。
        if prefix == bare || prefix.ends_with(&format!("::{bare}")) {
            return;
        }
        let e = self.type_name_prefixes.entry(bare.to_string()).or_default();
        if !e.iter().any(|p| p == prefix) {
            e.push(prefix.to_string());
        }
    }

    /// 记下一枚**具名枚举**的书写名与它所在的声明作用域 (`""` = 全局)。同作用域重复
    /// 登记 = 头文件重 include, 幂等; 自指条目 (`prefix` 以 `::名` 结尾) 一律不记 ——
    /// 理由与 [`Self::note_type_name_prefix`] 里 D440 那段逐字相同。
    fn note_const_scope(&mut self, bare: &str, scope: &str) {
        if bare.is_empty() || bare.contains("::") {
            return;
        }
        if !scope.is_empty() && (scope == bare || scope.ends_with(&format!("::{bare}"))) {
            return;
        }
        let e = self
            .const_scope_prefixes
            .entry(bare.to_string())
            .or_default();
        if !e.iter().any(|p| p == scope) {
            e.push(scope.to_string());
        }
    }

    /// 记下一些**模板形参名** (依赖名), 供 [`Self::canonical_type_arg_name`] 排除。
    pub fn note_formal_names<I: IntoIterator<Item = String>>(&mut self, names: I) {
        for n in names {
            if !n.is_empty() {
                self.formal_param_names.insert(n);
            }
        }
    }

    /// D204: 把一个**裸名**类类型实参归一到它在本 TU 内唯一的命名空间限定名。
    ///
    /// 与 [`Self::canonical_name`] 对模板名做的是同一件事、同一条判据, 只是对象换成
    /// 类型实参: 只有「该裸名唯一对应一个命名空间作用域的类型」时才归一。
    /// 返回 `None` (原样保留) 的四种情形:
    ///   * 名字已经带前缀 (它就是限定形, 幂等);
    ///   * 名字是模板形参 ([temp.dep.type]: 依赖名不代表任何具体类);
    ///   * 该裸名从未作为命名空间作用域类型名出现过 (可能是未登记的外来名);
    ///   * 前缀不止一个 (`a::X` 与 `b::X`, 或全局与 `ns::X` 并存) —— 歧义不猜。
    pub fn canonical_type_arg_name(&self, name: &str) -> Option<String> {
        if name.is_empty() || name.contains("::") {
            return None;
        }
        if self.formal_param_names.contains(name) {
            return None;
        }
        match self.type_name_prefixes.get(name).map(|v| v.as_slice()) {
            Some([only]) if !only.is_empty() => Some(format!("{only}::{name}")),
            _ => None,
        }
    }

    /// D619: 一枚类的**末段短名** → 它在本 TU 里唯一对应的那条完整书写链。
    ///
    /// 三条不答: ① 名字本身已带 `::` (那就是链, 无需还原); ② 是模板形参名
    /// ([temp.dep.type], 它代表哪一枚类要等代入); ③ 表里这条短名有**两票以上**的链
    /// (`A::I` 与 `B::I`, 或顶层 `I` 与 `A::I` 并存) —— 猜哪一条都是静默错值,
    /// 交回 `None` 让调用点维持原有的如实落空。
    /// 唯一那一票**等于短名自己** (顶层类) 时也交回 `None`: 链没有补出任何信息。
    pub fn unique_class_chain(&self, short: &str) -> Option<String> {
        if short.is_empty() || short.contains("::") || self.formal_param_names.contains(short) {
            return None;
        }
        match self.class_scope_chains.get(short).map(|v| v.as_slice()) {
            Some([only]) if only != short && !only.is_empty() => Some(only.clone()),
            _ => None,
        }
    }

    /// 登记一个 **typedef / using 别名**。
    ///
    /// 只登记**命名空间/全局作用域**的别名: 类体内的 `typedef T type;` 是**依赖名**
    /// (它的含义取决于实例化后的实参), 已由 `collect_member_names` 记在类体的成员名
    /// 表里; 把它当全局别名登记会让所有 `X::type` 共用一个目标类型, SFINAE 判据反而
    /// 失真。键名规则与 [`Self::index_plain_class`] 一致 (限定名 + 末段名, 末段先登记者赢)。
    pub fn index_type_alias(&mut self, prefix: &str, name: &str, target: &MangleType) {
        // D204: 别名与类名同为「命名空间作用域的类型名」, 进同一张裸名前缀表。
        self.note_type_name_prefix(name, prefix);
        // D1182: 前置类声明被 parser 编码成**自指占位** `Typedef { target:
        // Class(X), name: X }` (见 parser 侧注释), 它不是一个别名 —— 名字指的就
        // 是它自己。这种占位**不能**进 `type_aliases`: `fold_arg` 的 D291 自指护栏
        // 只拿**键**去比对 (`type_mentions_name(&target, &[n])`), 键是限定形
        // (`json::string`) 时看不见目标里的短名 (`string`) ⇒ 折成裸 `Class
        // ("string")`, 再在使用语境 (`std` / 全局) 里解析成**另一个**同名类。
        // 后果是静默错类型: GCC `json.h` 的 `object::set<JsonType>` 体内
        // `std::unique_ptr<JsonType>` 的 `release()` 返回 `std::string *` 而非
        // `json::string *`, 到非模板 `set (const char *, value *)` 处判
        // `invalid conversion from 'string *' to 'value *'`。
        if matches!(target, MangleType::Class(t) if t == name) {
            return;
        }
        if std::env::var_os("DCC_FOLD_TRACE").is_some() && name.contains("string") {
            eprintln!("[alias] {prefix}::{name} -> {target:?}");
        }
        let qualified = if prefix.is_empty() {
            name.to_string()
        } else {
            format!("{prefix}::{name}")
        };
        for key in [qualified, name.to_string()] {
            self.type_aliases
                .entry(key)
                .or_insert_with(|| target.clone());
        }
    }

    /// 查一个名字是否是别名 (完整书写优先, 末段名回退)。
    fn type_alias(&self, name: &str) -> Option<&MangleType> {
        self.type_aliases
            .get(name)
            .or_else(|| self.type_aliases.get(short_name(name)))
    }

    /// 别名目标类上的编译期常量 (`true_type::value` → `integral_constant<bool,1>::value`)。
    fn alias_member_constant(&self, target: &MangleType, member: &str, depth: u32) -> Option<i64> {
        if depth >= MAX_FOLD_DEPTH {
            return None;
        }
        match target {
            MangleType::Class(n) => self
                .plain_class_const(n, member, depth + 1)
                .or_else(|| self.class_template_const(n, &[], member, depth + 1)),
            MangleType::Template { name, args } => {
                self.class_template_const(name, args, member, depth + 1)
            },
            // 别名指向标量 (`typedef int myint;`) 时没有成员可取
            _ => None,
        }
    }

    /// 别名目标类里是否有名为 `member` 的成员 (递回走基类链与嵌套别名)。
    fn alias_has_member(&self, target: &MangleType, member: &str, depth: u32) -> bool {
        if depth >= MAX_FOLD_DEPTH {
            return true;
        }
        match target {
            MangleType::Class(n) => self.base_has_member(n, &[], member, depth + 1),
            MangleType::Template { name, args } => {
                self.class_member_exists(name, args, member, depth + 1)
            },
            // 目标类型看不出类体 (标量别名等): 拿不定主意不剪候选
            _ => true,
        }
    }

    /// 普通类 (含沿基类链上溯) 的编译期常量成员。
    fn plain_class_const(&self, class_name: &str, member: &str, depth: u32) -> Option<i64> {
        if depth >= MAX_FOLD_DEPTH {
            return None;
        }
        // 完整书写名优先, 拿不到再按短名回退: 同一个类在基类子句里可能带
        // `std::` 前缀, 在另一个使用点却不带 (取决于 `using namespace`)。
        let info = self
            .plain_classes
            .get(class_name)
            .or_else(|| self.plain_classes.get(short_name(class_name)));
        if let Some(info) = info {
            if let Some((_, v)) = info.consts.iter().find(|(n, _)| n == member) {
                return Some(*v);
            }
            for (base, base_args) in &info.bases {
                let v = if base_args.is_empty() {
                    self.plain_class_const(base, member, depth + 1)
                } else {
                    self.class_template_const(base, base_args, member, depth + 1)
                };
                if v.is_some() {
                    return v;
                }
            }
            return None;
        }
        // 名字不是类名而是 typedef 别名 (`: true_type`) —— 先把名字还原成目标类,
        // 否则继承链在这里断掉, `is_pointer<T*>::value` 折不出常量。
        if let Some(target) = self.type_alias(class_name) {
            let target = target.clone();
            return self.alias_member_constant(&target, member, depth);
        }
        None
    }

    /// [class.member.lookup]: 给定类体取常量 —— 先本类成员, 再沿基类链上溯。
    ///
    /// traits 的 `value` 几乎总是**继承**来的 (`struct is_pointer<T*> : true_type {}`),
    /// 所以上溯不是可选项。
    fn class_decl_const(
        &self,
        c: &crate::cpp::parser::ClassDecl,
        member: &str,
        depth: u32,
    ) -> Option<i64> {
        if depth >= MAX_FOLD_DEPTH {
            return None;
        }
        let info = plain_class_info(c);
        if let Some((_, v)) = info.consts.iter().find(|(n, _)| n == member) {
            return Some(*v);
        }
        // D375: 初值里引用**别的类模板常量**时, 空环境求值器够不着
        // (`poly_coeff_pair_traits<T1,T2>::result_kind` 的 `RANK(T1)` 链, 以及同
        // 类中先声明的 `signedness`)。这里把限定常量访问折成叶子、并按声明序把
        // 已求出的同类常量放进环境, 算术仍只有 `eval_cpp_const` 一份实现。
        if let Some(v) = self.class_decl_const_by_init(c, member, depth) {
            return Some(v);
        }
        for (base, base_args) in &info.bases {
            let v = if base_args.is_empty() {
                // 基类名空实参时两种可能: 普通类 (`: true_type`), 或零形参类模板。
                self.plain_class_const(base, member, depth + 1)
                    .or_else(|| self.class_template_const(base, &[], member, depth + 1))
            } else {
                self.class_template_const(base, base_args, member, depth + 1)
            };
            if v.is_some() {
                return v;
            }
        }
        None
    }

    /// D375: 按**声明序**求类体内 `static const` 成员初值。
    ///
    /// 两条真源各管一半: 限定常量访问的取值走 [`Self::class_member_constant`]
    /// (与特化匹配 / 默认实参折叠同一座查表), 算术 / 比较 / 三元走
    /// [`crate::cpp::cpp_const_eval::eval_cpp_const`]; 本函数只做「把够得着的
    /// 子式换成 `IntLit` 叶子」这一件事 (与 sema 的
    /// `prefold_qualified_consts` 同一分工)。
    ///
    /// 同一类里先声明的常量进 `env`: `poly_coeff_traits` 的
    /// `rank = sizeof (T) * 2 + !signedness` 正是这一形。求不出就跳过该成员
    /// (不猜值), 下游维持既有的「折不出」硬错。
    fn class_decl_const_by_init(
        &self,
        c: &crate::cpp::parser::ClassDecl,
        member: &str,
        depth: u32,
    ) -> Option<i64> {
        use crate::cpp::cpp_const_eval::{eval_cpp_const, prefold_qualified_consts};
        let mut env: std::collections::HashMap<String, i128> = std::collections::HashMap::new();
        // D595 [basic.lookup.unqual]/1: 非限定名沿**词法外层**向上找。外层各作用域引入的
        // 具名常量按「由外向内」铺进 env (内层覆盖外层 = 内层先命中), 本类体自己的成员仍按
        // 声明序在下面边走边加 —— 于是「本类里后声明的名字」不会提前可见, 而外层的名字始终
        // 可见, 这正是标准的形状 (修前外层一环都没有, `static const E v = A;` 里的 `A`
        // 恒为「求不出」)。
        for scope in self.const_scope_chain(&c.name).iter().rev() {
            if let Some(list) = self.scope_consts.get(scope) {
                for (n, v) in list {
                    env.insert(n.clone(), *v as i128);
                }
            }
        }
        for m in &c.members {
            let (name, init) = match m {
                CppDecl::MemberVar {
                    name,
                    is_static: true,
                    init: Some(init),
                    // [class.bit]/4: 静态数据成员不能是位域。
                    bit_width: None,
                    ..
                }
                | CppDecl::GlobalVar {
                    name,
                    init: Some(init),
                    ..
                } => (name, init),
                CppDecl::Enum { variants, .. } => {
                    let mut next: i64 = 0;
                    for (vn, vi) in variants {
                        let v = match vi {
                            Some(text) => match const_int_from_text(text) {
                                Some(x) => x,
                                None => continue,
                            },
                            None => next,
                        };
                        if vn == member {
                            return Some(v);
                        }
                        env.insert(vn.clone(), v as i128);
                        next = v.saturating_add(1);
                    }
                    continue;
                },
                _ => continue,
            };
            let mut e = init.clone();
            let folded_any = std::cell::Cell::new(false);
            prefold_qualified_consts(&mut e, &|node| {
                let v = self.const_node_value(node, depth + 1);
                if v.is_some() {
                    folded_any.set(true);
                } else if std::env::var("DCC_TPL_DEBUG").is_ok()
                    && matches!(node, CppExpr::TplStaticAccess { .. } | CppExpr::Member(..))
                {
                    eprintln!("[tpl] d375 node miss: {:?}", node);
                }
                v.map(i128::from)
            });
            let Some(v) = eval_cpp_const(&e, &env) else {
                if std::env::var("DCC_TPL_DEBUG").is_ok()
                    && matches!(member, "result_kind" | "rank" | "signedness" | "precision")
                {
                    eprintln!(
                        "[tpl] d375 init {member}::{}: env={:?} prefolded_any={} eval=None",
                        name,
                        env,
                        folded_any.get()
                    );
                }
                if name == member {
                    return None;
                }
                continue;
            };
            if name == member {
                return Some(v as i64);
            }
            env.insert(name.clone(), v);
        }
        None
    }

    /// D375: 常量初值表达式里一个**限定常量访问**节点的取值。
    /// 只认「类模板/类作用域常量」的两种书写形态; 其余 (裸名 / 算式) 交回
    /// `eval_cpp_const` —— 裸名由 [`Self::class_decl_const_by_init`] 的 `env` 提供。
    fn const_node_value(&self, e: &CppExpr, depth: u32) -> Option<i64> {
        match e {
            CppExpr::TplStaticAccess {
                name,
                args,
                tail,
                member,
            } => {
                if tail.is_empty() {
                    return self.class_member_constant(name, args, member, depth);
                }
                // D616: `A<..>::B<..>::member` —— 链头段 + 链尾先按唯一真源折到
                // 那枚类实例, 再在它的类体里取常量。链折不动就如实 None (不猜)。
                let target = self.resolve_type_chain(name, args, tail)?;
                let c = self.class_decl_of_type(&target)?;
                self.class_decl_const(&c, member, depth + 1)
            },
            CppExpr::Member(obj, member) => match &**obj {
                CppExpr::Ident(cls) => self.class_member_constant(cls, &[], member, depth),
                _ => None,
            },
            CppExpr::TypeTrait {
                k: crate::cpp::parser::TraitKind::IsStandardLayout,
                ty,
            } => self.standard_layout_type(ty, 0).map(i64::from),
            // `wi::FLEXIBLE_PRECISION` 这类命名空间作用域的具名常量: 注册表里
            // 只有**类**作用域的表, 命名空间常量在 parser 期已折成字面量,
            // 走到这里说明它没有数值 —— 如实返回 None。
            _ => None,
        }
    }

    /// `name<args>::member` 的编译期常量求值: 无实参时先按普通类查, 再按类模板
    /// 实例查 (两条路径在 [temp.arg.nontype] 折叠里都要走: `std::true_type::value`
    /// 与 `is_pointer<int*>::value` 是同一个书写形态)。
    fn class_member_constant(
        &self,
        name: &str,
        args: &[MangleType],
        member: &str,
        depth: u32,
    ) -> Option<i64> {
        if depth >= MAX_FOLD_DEPTH {
            return None;
        }
        if args.is_empty() {
            if let Some(v) = self.plain_class_const(name, member, depth + 1) {
                return Some(v);
            }
        }
        self.class_template_const(name, args, member, depth + 1)
    }

    fn class_member_chain_constant(
        &self,
        name: &str,
        args: &[MangleType],
        tail: &[TplSegment],
        depth: u32,
    ) -> Option<i64> {
        if depth >= MAX_FOLD_DEPTH || tail.len() < 2 {
            return None;
        }
        let folded = self.fold_args_inner(args, depth);
        let filled = self.fill_template_id(name, &folded, depth + 1);
        self.class_member_chain_constant_filled(name, &filled, tail, depth + 1)
    }

    fn class_member_chain_constant_filled(
        &self,
        name: &str,
        args: &[MangleType],
        tail: &[TplSegment],
        depth: u32,
    ) -> Option<i64> {
        if depth >= MAX_FOLD_DEPTH || tail.len() < 2 {
            return None;
        }
        let last = tail.last()?;
        if !last.args.is_empty() {
            return None;
        }
        let (decl, params, bound) = self.matched_class_body(name, args);
        let CppDecl::Class(mut owner) = decl else {
            return self
                .class_decl_named(name)
                .and_then(|owner| self.class_member_chain_constant_in_owner(owner, tail, depth));
        };
        if !params.is_empty() && params.len() == bound.len() {
            owner = substitute_class_consts(&owner, &params, &bound);
        }
        self.class_member_chain_constant_in_owner(owner, tail, depth)
    }

    fn class_member_chain_constant_in_owner(
        &self,
        mut owner: ClassDecl,
        tail: &[TplSegment],
        depth: u32,
    ) -> Option<i64> {
        let last = tail.last()?;
        for link in &tail[..tail.len() - 1] {
            owner = self.member_link_instance(&owner, link)?;
        }
        self.class_decl_const(&owner, &last.name, depth + 1)
    }

    /// 已实例化类体 / 匹配到的特化体里的常量成员取值 (`X<Args>::value`)。
    fn class_template_const(
        &self,
        name: &str,
        args: &[MangleType],
        member: &str,
        depth: u32,
    ) -> Option<i64> {
        if depth >= MAX_FOLD_DEPTH {
            return None;
        }
        let name = self.canonical_name(name);
        let name = name.as_str();
        // 折叠后的实参才是与实例化同源的 key (嵌套子式可能还未折)
        let args = self.fold_args_inner(args, depth);
        // D375: 省略的尾部默认实参必须先补齐, 偏特化才可能匹配
        // (`poly_coeff_traits<unsigned short>` 的第二个形参 `wi::int_traits<T>::precision_type`
        // 决定选哪一条 `<T, wi::FLEXIBLE_PRECISION>`). 不补则 `get_best_match`
        // 按主模板返回**只有声明**的体, 常量永远折不出。
        let args = self.fill_template_id(name, &args, depth + 1);
        if std::env::var("DCC_TPL_DEBUG").is_ok() && name.contains("poly_coeff_traits") {
            let kind = match self.get_best_match(name, &args) {
                BestMatchResult::FullSpec(_) => "full",
                BestMatchResult::PartialSpec(_) => "partial",
                BestMatchResult::Primary(_) => "primary",
                BestMatchResult::NotFound => "none",
            };
            let cached = self.inst_cache.contains_key(&Self::key_for(name, &args));
            eprintln!(
                "[tpl] d375 ctc {name}<{}>::{member} kind={kind} cached={cached}",
                args.iter().map(type_key).collect::<Vec<_>>().join(",")
            );
        }
        if let Some(CppDecl::Class(c)) = self.inst_cache.get(&Self::key_for(name, &args)) {
            if let Some(v) = self.class_decl_const(c, member, depth + 1) {
                return Some(v);
            }
        }
        // 偏特化体可能只带短名，求值时须恢复规范模板名的词法命名空间。
        let (decl, params, bound) = self.matched_class_body(name, &args);
        if params.is_empty() {
            let v = match &decl {
                CppDecl::Class(c) => {
                    let mut c = c.clone();
                    c.name = name.to_string();
                    self.class_decl_const(&c, member, depth + 1)
                },
                _ => None,
            };
            if ntf_trace_on() {
                eprintln!(
                    "[ntf] class_template_const {}<[{}]>::{} -> {} (matched body consts=[{}])",
                    name,
                    args.iter().map(type_key).collect::<Vec<_>>().join(","),
                    member,
                    v.map(|x| x.to_string())
                        .unwrap_or_else(|| "NONE".to_string()),
                    match &decl {
                        CppDecl::Class(c) => plain_class_info(c)
                            .consts
                            .iter()
                            .map(|(n, x)| format!("{n}={x}"))
                            .collect::<Vec<_>>()
                            .join(","),
                        _ => "<no class decl>".to_string(),
                    }
                );
            }
            return match decl {
                CppDecl::Class(_) => v,
                _ => None,
            };
        }
        // 特化体可能仍带形参 (`: integral_constant<bool, v>`), 代入主模板实参后取值。
        let out = match decl {
            CppDecl::Class(c) => {
                let mut c = substitute_class_consts(&c, &params, &bound);
                c.name = name.to_string();
                self.class_decl_const(&c, member, depth + 1)
            },
            _ => None,
        };
        if ntf_trace_on() {
            eprintln!(
                "[ntf] class_template_const {}<[{}]>::{} -> {} (substituted body)",
                name,
                args.iter().map(type_key).collect::<Vec<_>>().join(","),
                member,
                out.map(|x| x.to_string())
                    .unwrap_or_else(|| "NONE".to_string()),
            );
        }
        out
    }

    /// D208: `X<args>::m` 的 m 若是一个 `static const` **数据成员**, 且它的**初值本身
    /// 是一个具名常量** (`Ident` / `QualifiedAccess`), 返回那个常量的**书写形态**节点。
    ///
    /// 这是 [temp.arg.nontype] 的一半、[temp.type]/1 的另一半: 折不出整数不等于这个
    /// 实参没有身份。`gcc/wide-int.h:1108` 的
    /// `static const enum precision_type precision_type = VAR_PRECISION;` 里,
    /// `int_traits<T>::precision_type` 与使用点手写的 `wi::VAR_PRECISION` 指的是
    /// **同一个枚举量** ([basic.scope.namespace]: 同一作用域里一个名字只绑一个实体;
    /// 枚举量与其同名类型不可共存), 所以把前者改写成后者那种节点形状, 「省略默认」
    /// 与「写全默认」两个使用点才会算出同一个实参键、同一个实例、同一份布局。
    ///
    /// 只改**形状**不改**值**: 折不出数就保持折不出, 绝不猜一个数交下游。
    /// 任一环节不成立即 `None` (调用方维持既有形状):
    /// - 找不到类体 / 成员不是 `static` 带初值的 `MemberVar`;
    /// - 初值是算式、字面量、`sizeof` 等 (不是具名常量);
    /// - 所属类的包围作用域**本身是个类** (前缀是外层类而非命名空间时, 枚举量的
    ///   可见性规则是 [basic.scope.class] 那一套, 这里没有足够信息写出确定的限定名)。
    fn member_const_written_name(
        &self,
        class: &str,
        args: &[MangleType],
        member: &str,
        depth: u32,
    ) -> Option<MangleType> {
        if depth >= MAX_FOLD_DEPTH {
            return None;
        }
        let canon = self.canonical_name(class);
        let canon = canon.as_str();
        let (decl, params, bound) = self.matched_class_body(canon, args);
        let c = match decl {
            CppDecl::Class(c) => c,
            _ => return None,
        };
        let dependent_decl = c.members.iter().any(|m| match m {
            CppDecl::MemberVar {
                name,
                is_static: true,
                init: Some(init),
                ..
            } if name == member => match init {
                CppExpr::Ident(v) => params.iter().any(|p| p == v || p == short_name(v)),
                CppExpr::QualifiedAccess(path, _) => {
                    path.iter().any(|seg| params.iter().any(|p| p == seg))
                },
                _ => false,
            },
            _ => false,
        });
        if dependent_decl {
            return None;
        }
        let c = if params.is_empty() {
            c
        } else {
            substitute_class_consts(&c, &params, &bound)
        };
        let init = c.members.iter().find_map(|m| match m {
            CppDecl::MemberVar {
                name,
                is_static: true,
                init: Some(i),
                ..
            } if name == member => Some(i.clone()),
            _ => None,
        });
        let init = match init {
            Some(i) => i,
            None => {
                // D375: 常量可以**继承**而来 (`int_traits<unsigned short> :
                // primitive_int_traits<unsigned short, false>` 的 `precision_type`)。
                // 声明仍在基类作用域里, 沿用同一条规则在基类体里找; 返回的已是
                // 基类作用域拼好的完整名, 不再被这里的 scope 二次加前缀。
                let info = plain_class_info(&c);
                for (base, base_args) in &info.bases {
                    if let Some(v) =
                        self.member_const_written_name(base, base_args, member, depth + 1)
                    {
                        return Some(v);
                    }
                }
                return None;
            },
        };
        let (qual, last) = match &init {
            CppExpr::Ident(v) if !v.is_empty() => (String::new(), v.clone()),
            CppExpr::QualifiedAccess(parts, last) if !last.is_empty() => (
                parts
                    .iter()
                    .filter(|p| !p.is_empty())
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("::"),
                last.clone(),
            ),
            _ => return None,
        };
        // 所属类的包围作用域 (`wi::int_traits` -> `wi`; `int_traits` -> 全局)。
        let scope = match canon.rfind("::") {
            Some(i) => &canon[..i],
            None => "",
        };
        if !scope.is_empty()
            && (self.plain_classes.contains_key(scope)
                || self
                    .templates
                    .iter()
                    .any(|t| t.name == scope || t.name == short_name(scope)))
        {
            return None;
        }
        let full = if qual.is_empty() {
            scope.to_string()
        } else if scope.is_empty() {
            qual
        } else {
            format!("{scope}::{qual}")
        };
        if ntf_trace_on() {
            eprintln!(
                "[ntf] member_const_written_name {}::{} 初值具名为 -> Class(\"{}{}\")",
                canon,
                member,
                full,
                if full.is_empty() { "" } else { "::" }
            );
        }
        // 目标形状**只有一个选择**: 使用点手写 `pct<int, wi::VAR>` 时 parser 给的实参节点
        // 就是 `Class("wi::VAR")` (`-dump-ast` 实测), 折叠产物必须与它**逐字段同一**,
        // 否则「省略默认」与「写全默认」两个使用点会算出两份实参键、两个实例类名、
        // 两份布局 —— [temp.type]/1 要求的正是同一个类只有一个实体。
        Some(MangleType::Class(if full.is_empty() {
            last
        } else {
            format!("{full}::{last}")
        }))
    }

    /// D208: `X` 是否**确定不是**一个类型名 (类 / 类模板 / typedef-using 别名都不是)。
    ///
    /// 只有在这条成立时 `X::m` 才可能是个**限定值名** (`X` 是命名空间), 折叠才敢改写
    /// 成 `Class("X::m")`。`X` 是类时 `X::m` 优先是依赖类型名 (`typename X::type`),
    /// 那是别名展开的入口, 塌成一个 `Class` 会让下游再也展不开 ([temp.dep.type]/7)。
    /// 查不到 = 不能确定它不是类型 -> 返回 `false` (不改写), 与改前逐字节一致。
    fn qualifier_is_not_a_type(&self, name: &str) -> bool {
        if name.is_empty() || name.contains(' ') {
            return false;
        }
        let short = short_name(name);
        let known = |n: &str| {
            self.plain_classes.contains_key(n)
                || self.has_template_exact(n)
                || self.type_aliases.contains_key(n)
                || self.fwd_class_templates.contains_key(n)
        };
        !(known(name) || known(short))
    }

    /// D208: 一个**具名常量 / 具名类型**实参的「书写名键」: `ns::NAME` -> `ns_NAME`,
    /// 裸名 `NAME` -> `NAME`。口径与 [`parse_pattern_arg`] 给 [`PatternArg::Concrete`]
    /// 记的键 (`s.replace("::", "_")`, 且 D204 的 [`normalize_written_arg_text`] 已把
    /// token 拼接留下的空白去掉) **逐字一致**, 因此偏特化模式里手写的限定名可以与
    /// 「默认实参折叠后的具名常量」按声明身份比对。
    fn written_const_key(&self, ty: &MangleType) -> Option<String> {
        match ty {
            MangleType::TplMember { name, args, tail }
                if args.is_empty()
                    && !name.is_empty()
                    && tail.iter().all(|l| l.args.is_empty() && !l.name.is_empty()) =>
            {
                // D212: 全链都是**无实参**的限定名时, 它就是「书写限定名常量」
                // (`wi::pt` / `ns::inner::val`) 的一形, 按声明身份比对。键的拼法与
                // 下面 `Class(n)` 一支以及 [`parse_pattern_arg`] 的
                // `PatternArg::Concrete` (`s.replace("::", "_")`) 逐字一致:
                // 头名与每个链接名用 `_` 依序拼接, 段内的 `::` 同样折成 `_`。
                let mut key = name.replace("::", "_");
                for l in tail {
                    key.push('_');
                    key.push_str(&l.name.replace("::", "_"));
                }
                Some(key)
            },
            MangleType::Class(n) => {
                let norm = normalize_written_arg_text(n);
                if norm.is_empty() || norm.contains(' ') {
                    None
                } else {
                    Some(norm.replace("::", "_"))
                }
            },
            _ => None,
        }
    }

    /// [temp.deduct]/8 判据: `name<args>::member` 代入后是否真的存在。
    ///
    /// 存在 = 命中的类体 (已实例化的优先, 它携带代入后的成员) 或它的**基类**里有
    /// 同名成员 (`traits<T>::value_type` 来于基类是常见写法)。
    /// 拿不定主意时返 true: 只有“确实看到类体但里面没这个成员”才是替换失败。
    pub fn class_member_exists(
        &self,
        name: &str,
        args: &[MangleType],
        member: &str,
        depth: u32,
    ) -> bool {
        if depth >= MAX_FOLD_DEPTH {
            return true;
        }
        let cname = self.canonical_name(name);
        let name = cname.as_str();
        let args = self.fold_args_inner(args, depth);
        if args.is_empty() {
            if let Some(target) = self.type_alias(name) {
                let target = target.clone();
                return self.alias_has_member(&target, member, depth);
            }
        }
        if let Some(CppDecl::Class(c)) = self.inst_cache.get(&Self::key_for(name, &args)) {
            return self.class_decl_has_member(c, member, depth);
        }
        // 匹配前先补齐默认实参 ([temp.arg]/9): 少写尾部实参的 `X<A>` 与写全的
        // `X<A,默认…>` 是同一个特化, 按书写元数直接匹配会一律落空。
        let norm = self.normalize_template_id(name, &args);
        let norm = norm.as_slice();
        match self.matched_class_body(name, norm) {
            // D374: 头段是**已声明**的类模板 (注册过的主模板, 或 D101 只记了前置
            // 声明的那种), 却连一个特化体都匹配不出, 这时两种成因必须分开:
            // - 实参里有**证得出来**的无效成员访问 (`int_traits<poly_int<…>>::…`:
            //   `int_traits` 只有前置声明, 没有任何覆盖 `poly_int` 的特化), 这是
            //   [temp.deduct]/8 的替换失败, 候选要剪掉。旧写法一律放行, 于是
            //   `operator <= (poly_uint16, int)` 的返回类型
            //   `binary_traits<poly_uint16,int>::signed_predicate_result` 被判可行,
            //   实例体把 `int_traits<poly_int<…>>::precision_type` 当类型继续走,
            //   下游只能报 `unknown class type` (generator polyres 的
            //   HWI_COMPUTABLE_MODE_P; g++ 同位置报 incomplete type)。
            // - 只是 dcc 自己折不动 (`poly_result<ushort, if_nonpoly<int>::type>`
            //   的 `result_kind` 默认式), 特化在 g++ 里其实成立 —— 拿不定主意保持
            //   放行。
            // 实参里残留未绑定模板形参时同样判定不了, 保守放行。
            (CppDecl::Empty, _, _) => {
                let known = self.find(name).is_some()
                    || self.fwd_class_templates.contains_key(short_name(name));
                if !known {
                    // 名字不在注册表 (模板模板形参占位等): 不剪候选
                    return true;
                }
                let names: Vec<String> = self.formal_param_names.iter().cloned().collect();
                norm.iter().any(|a| mentions_params(a, &names, 0))
                    || !norm
                        .iter()
                        .any(|a| self.arg_has_unformable_member(a, depth + 1))
            },
            (CppDecl::Class(c), _, _) => self.class_decl_has_member(&c, member, depth),
            _ => true,
        }
    }

    /// D374: 实参形态里是否含**证得出来**的无效成员访问 —— 头段是已声明类模板,
    /// 却连一个特化体都匹配不出 (`int_traits<poly_int<…>>::precision_type` 正是
    /// 这一形: `int_traits` 只有前置声明, 没有任何覆盖 `poly_int` 的特化)。用它把
    /// 「真的不存在」与「dcc 自己折不动」区分开, 只有前者允许剪候选。
    fn arg_has_unformable_member(&self, ty: &MangleType, depth: u32) -> bool {
        if depth >= MAX_FOLD_DEPTH {
            return false;
        }
        let rec = |t: &MangleType| self.arg_has_unformable_member(t, depth + 1);
        match ty {
            MangleType::TplMember { name, args, tail } => {
                let cname = self.canonical_name(name);
                let cname = cname.as_str();
                let known = self.find(cname).is_some()
                    || self.fwd_class_templates.contains_key(short_name(cname));
                if known {
                    let norm = self.normalize_template_id(cname, args);
                    if matches!(self.matched_class_body(cname, &norm), (CppDecl::Empty, _, _)) {
                        return true;
                    }
                }
                args.iter().any(rec) || tail.iter().any(|l| l.args.iter().any(rec))
            },
            MangleType::Template { args, .. } => args.iter().any(rec),
            MangleType::Pointer { to: t, .. }
            | MangleType::Reference { to: t, .. }
            | MangleType::RvalueReference { to: t, .. }
            | MangleType::Array(t, _)
            | MangleType::ArrayDyn(t, _)
            | MangleType::Complex(t) => rec(t),
            MangleType::VariadicPack(p) => p.iter().any(rec),
            MangleType::Function { ret, params } => rec(ret) || params.iter().any(rec),
            MangleType::NtExpr(_, operands) => operands.iter().any(rec),
            // D317: 顶层 cv 不影响「类型是否提到这个名字」。
            MangleType::Qualified { to, .. } => rec(to),
            _ => false,
        }
    }

    /// 类体 (含沿基类链) 是否有名为 `member` 的成员。
    fn class_decl_has_member(
        &self,
        c: &crate::cpp::parser::ClassDecl,
        member: &str,
        depth: u32,
    ) -> bool {
        if depth >= MAX_FOLD_DEPTH {
            return true;
        }
        let info = plain_class_info(c);
        if info.member_names.iter().any(|n| n == member) {
            return true;
        }
        info.bases
            .iter()
            .any(|(base, base_args)| self.base_has_member(base, base_args, member, depth + 1))
    }

    /// 基类 (普通类或类模板) 里是否有某成员。基类**定义查不到**时返 true ——
    /// 拿不定主意不剪候选 (前向声明的基类 / 模板模板形参占位)。
    fn base_has_member(
        &self,
        base: &str,
        base_args: &[MangleType],
        member: &str,
        depth: u32,
    ) -> bool {
        if depth >= MAX_FOLD_DEPTH {
            return true;
        }
        if !base_args.is_empty() {
            return self.class_member_exists(base, base_args, member, depth);
        }
        match self
            .plain_classes
            .get(base)
            .or_else(|| self.plain_classes.get(short_name(base)))
        {
            Some(info) => {
                info.member_names.iter().any(|n| n == member)
                    || info
                        .bases
                        .iter()
                        .any(|(nb, ab)| self.base_has_member(nb, ab, member, depth + 1))
            },
            None => {
                // 基类名是个 typedef 别名 (`struct is_pointer<T*> : true_type {}`):
                // 必须展开到目标类再查, 否则“成员是否存在”只能答“不知道”。
                match self.type_alias(base) {
                    Some(target) => {
                        let target = target.clone();
                        self.alias_has_member(&target, member, depth)
                    },
                    None => true,
                }
            },
        }
    }

    /// 实参 `name<args>` 命中的类体, 以及**该体自己的**形参名/对应绑定。
    ///
    /// 主模板路径的形参与实参一一对应; 长度不等时 (还有默认实参未填,
    /// 而 `resolve_args` 在折叠路径里不可用 —— 它会反过来再走一次折叠)
    /// 不做代入, 只认类体里的字面量常量。
    fn matched_class_body(
        &self,
        name: &str,
        args: &[MangleType],
    ) -> (CppDecl, Vec<String>, Vec<MangleType>) {
        match self.get_best_match(name, args) {
            BestMatchResult::FullSpec(full) => {
                (CppDecl::Class(full.class.clone()), Vec::new(), Vec::new())
            },
            BestMatchResult::PartialSpec(partial) => {
                // 偏特化体自带一套形参 (`enable_if<true, T>` 只有 `T`), 绑定由
                // 已选中的 `pick_partial` 给出; 两者长度一致才能代入。
                if partial.2.len() == partial.1.len() {
                    (partial.0.clone(), partial.1.clone(), partial.2.clone())
                } else {
                    (CppDecl::Empty, Vec::new(), Vec::new())
                }
            },
            BestMatchResult::Primary(td) => {
                let params = td.param_names.clone();
                if !params.is_empty() && params.len() == args.len() {
                    (td.decl.clone(), params, args.to_vec())
                } else {
                    (td.decl.clone(), Vec::new(), Vec::new())
                }
            },
            BestMatchResult::NotFound => (CppDecl::Empty, Vec::new(), Vec::new()),
        }
    }

    /// 把模板**实参表**里的编译期常量子式折成 `MangleType::NonType`。
    ///
    /// [temp.arg.nontype] 规定非类型实参是一个常量表达式, 而 traits 惯用法把它写成
    /// 类作用域的限定名 (`enable_if<is_pointer<T>::value, int>` 的首个实参)。AST 里
    /// 它是 `TplMember { name: "is_pointer", args: […], member: "value" }`, 不先折成
    /// 常量就参与实例化会两处同时失效:
    /// - 偏特化匹配比的是 key (`tm_is_pointer_p_int_value` 对比 pattern `true`),
    ///   `enable_if<true, T>` 永远选不中 -> 实例只剩主模板 (没有 `type` 别名);
    /// - 实例名把整个子式当类名编码进去
    ///   (`__dcc_template_enable_if_tm_is_pointer_p_int_value_int`)。
    ///
    /// 所有以实参表为输入的公开入口 (key / 匹配 / 命名 / typedef 展开) 都先过这一道
    /// 折叠, 保证三者同源。折叠幂等: 折成 `NonType` 后不再触发查找。
    ///
    /// D317: 这一道还负责把 `decltype(expr)` 实参换成**它所表示的类型**
    /// (见 `fold_arg` 的 `DecltypeOf` 臂) —— 同一个理由: 只有在这里折, 三条下游才
    /// 可能同源; 在任何一个下游单独折都会让注册键与查找键分家。
    pub fn fold_args(&self, args: &[MangleType]) -> Vec<MangleType> {
        args.iter().map(|a| self.fold_arg(a, 0)).collect()
    }

    /// 折叠**单个**类型/实参形态 (`X<Args>::member` 是常量时得 `NonType`,
    /// 依赖子式叶子全成常量时也一样)。用于下游展开嵌套名时区分“值”与“类”。
    pub fn fold_constant(&self, ty: &MangleType) -> MangleType {
        self.fold_arg(ty, 0)
    }

    fn standard_layout_type(&self, ty: &MangleType, depth: u32) -> Option<bool> {
        self.standard_layout_type_rec(ty, depth, &mut Vec::new())
    }

    fn standard_layout_type_rec(
        &self,
        ty: &MangleType,
        depth: u32,
        stack: &mut Vec<String>,
    ) -> Option<bool> {
        if depth >= MAX_FOLD_DEPTH {
            return None;
        }
        match ty {
            MangleType::Void
            | MangleType::Function { .. }
            | MangleType::Reference { .. }
            | MangleType::RvalueReference { .. } => Some(false),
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
            | MangleType::Int128
            | MangleType::UInt128
            | MangleType::Wchar
            | MangleType::Char16
            | MangleType::Char32
            | MangleType::Float
            | MangleType::Double
            | MangleType::LongDouble
            | MangleType::NullPtr
            | MangleType::Pointer { .. }
            | MangleType::MemberPointer { .. } => Some(true),
            MangleType::Complex(inner)
            | MangleType::Qualified { to: inner, .. }
            | MangleType::Array(inner, _)
            | MangleType::ArrayDyn(inner, _) => {
                self.standard_layout_type_rec(inner, depth + 1, stack)
            },
            MangleType::Class(name) => {
                let name = crate::cpp::sema::elaborated_tag_name(name).unwrap_or(name);
                if self.standard_layout_enum_name(name).is_some() {
                    return Some(true);
                }
                if let Some(target) = self.standard_layout_alias(name) {
                    return self.standard_layout_type_rec(&target, depth + 1, stack);
                }
                self.standard_layout_class_facts(ty, stack)
                    .map(|facts| facts.is_standard_layout)
            },
            MangleType::Template { .. } => self
                .standard_layout_class_facts(ty, stack)
                .map(|facts| facts.is_standard_layout),
            _ => None,
        }
    }

    fn standard_layout_enum_name(&self, name: &str) -> Option<String> {
        if name.contains("::") {
            self.enum_types
                .values()
                .flatten()
                .find(|full| full.as_str() == name)
                .cloned()
        } else {
            match self.enum_types.get(name).map(Vec::as_slice) {
                Some([only]) => Some(only.clone()),
                _ => None,
            }
        }
    }

    fn standard_layout_alias(&self, name: &str) -> Option<MangleType> {
        let key = if name.contains("::") {
            name.to_string()
        } else {
            match self.type_name_prefixes.get(name).map(Vec::as_slice) {
                Some([prefix]) if prefix.is_empty() => name.to_string(),
                Some([prefix]) => format!("{prefix}::{name}"),
                _ => return None,
            }
        };
        self.type_aliases.get(&key).cloned()
    }

    fn standard_layout_plain_class_name(&self, name: &str) -> Option<String> {
        if name.contains("::") {
            self.plain_classes
                .contains_key(name)
                .then(|| name.to_string())
        } else {
            match self.class_scope_chains.get(name).map(Vec::as_slice) {
                Some([only]) if self.plain_classes.contains_key(only) => Some(only.clone()),
                _ => None,
            }
        }
    }

    fn standard_layout_class_id(&self, ty: &MangleType, depth: u32) -> Option<String> {
        if depth >= MAX_FOLD_DEPTH {
            return None;
        }
        match ty {
            MangleType::Class(name) => {
                let name = crate::cpp::sema::elaborated_tag_name(name).unwrap_or(name);
                if self.standard_layout_enum_name(name).is_some() {
                    return None;
                }
                if let Some(target) = self.standard_layout_alias(name) {
                    return self.standard_layout_class_id(&target, depth + 1);
                }
                if let Some(id) = self.standard_layout_plain_class_name(name) {
                    return Some(format!("class:{id}"));
                }
                self.class_decl_of_type(ty).map(|_| format!("class:{name}"))
            },
            MangleType::Template { name, args } => {
                let name = self.canonical_name(name);
                let args =
                    self.fill_template_id(&name, &self.fold_args_inner(args, depth), depth + 1);
                Some(format!("template:{}", type_key(&MangleType::Template { name, args })))
            },
            _ => None,
        }
    }

    fn standard_layout_class_facts(
        &self,
        ty: &MangleType,
        stack: &mut Vec<String>,
    ) -> Option<RegistryLayoutFacts> {
        match ty {
            MangleType::Class(name) => {
                let name = crate::cpp::sema::elaborated_tag_name(name).unwrap_or(name);
                if self.standard_layout_enum_name(name).is_some() {
                    return None;
                }
                if let Some(target) = self.standard_layout_alias(name) {
                    return self.standard_layout_class_facts(&target, stack);
                }
                if let Some(id) = self.standard_layout_plain_class_name(name) {
                    let info = self.plain_classes.get(&id)?;
                    return self.plain_class_standard_layout(&id, info, stack);
                }
                self.class_decl_standard_layout(ty, stack)
            },
            MangleType::Template { .. } => self.class_decl_standard_layout(ty, stack),
            _ => None,
        }
    }

    fn plain_class_standard_layout(
        &self,
        id: &str,
        info: &PlainClassInfo,
        stack: &mut Vec<String>,
    ) -> Option<RegistryLayoutFacts> {
        if stack.iter().any(|current| current == id) {
            return None;
        }
        stack.push(id.to_string());
        let facts = self.plain_class_layout_facts(info, stack);
        stack.pop();
        facts
    }

    fn class_decl_standard_layout(
        &self,
        ty: &MangleType,
        stack: &mut Vec<String>,
    ) -> Option<RegistryLayoutFacts> {
        let id = self.standard_layout_class_id(ty, 0)?;
        if stack.iter().any(|current| current == &id) {
            return None;
        }
        let class = self.class_decl_of_type(ty)?;
        stack.push(id);
        let facts = self.plain_class_layout_facts(&plain_class_info(&class), stack);
        stack.pop();
        facts
    }

    fn plain_class_layout_facts(
        &self,
        info: &PlainClassInfo,
        stack: &mut Vec<String>,
    ) -> Option<RegistryLayoutFacts> {
        let layout = info.layout.as_ref()?;
        let mut facts = RegistryLayoutFacts {
            is_standard_layout: !layout.has_virtual_fn && !layout.has_virtual_base,
            has_fields: !layout.fields.is_empty(),
            base_ids: Vec::new(),
        };
        let mut first_access = None;
        for (ty, access) in &layout.fields {
            facts.is_standard_layout &= self.standard_layout_type_rec(ty, 0, stack)?;
            if !layout.is_union {
                match first_access {
                    Some(first) if first != *access => facts.is_standard_layout = false,
                    None => first_access = Some(*access),
                    _ => {},
                }
            }
        }

        let mut seen_bases = std::collections::HashSet::new();
        let mut base_branches_with_fields = 0usize;
        for (name, args) in &info.bases {
            let base_ty = if args.is_empty() {
                MangleType::Class(name.clone())
            } else {
                MangleType::Template {
                    name: name.clone(),
                    args: args.clone(),
                }
            };
            let base_id = self.standard_layout_class_id(&base_ty, 0)?;
            let base = self.standard_layout_class_facts(&base_ty, stack)?;
            if !seen_bases.insert(base_id.clone()) {
                facts.is_standard_layout = false;
            }
            for inherited_id in &base.base_ids {
                if !seen_bases.insert(inherited_id.clone()) {
                    facts.is_standard_layout = false;
                }
            }
            facts.base_ids.push(base_id);
            facts.base_ids.extend(base.base_ids);
            facts.is_standard_layout &= base.is_standard_layout;
            facts.has_fields |= base.has_fields;
            base_branches_with_fields += usize::from(base.has_fields);
        }
        if !layout.fields.is_empty() && base_branches_with_fields != 0 {
            facts.is_standard_layout = false;
        }
        if layout.fields.is_empty() && base_branches_with_fields > 1 {
            facts.is_standard_layout = false;
        }
        Some(facts)
    }

    fn fold_args_inner(&self, args: &[MangleType], depth: u32) -> Vec<MangleType> {
        args.iter().map(|a| self.fold_arg(a, depth + 1)).collect()
    }

    /// 折叠单个实参; 类型层级 (`Pointer`/`Reference`/`Array`/函数类型/参数包/
    /// 嵌套 `Template`) 里的子实参同样递归处理。
    fn fold_arg(&self, ty: &MangleType, depth: u32) -> MangleType {
        if depth >= MAX_FOLD_DEPTH {
            return ty.clone();
        }
        match ty {
            MangleType::TplMember { name, args, tail } => {
                let Some((inner, folded_tail)) = self.prepare_tpl_member(name, args, tail, depth)
                else {
                    return ty.clone();
                };
                let all_links_plain = folded_tail.iter().all(|link| link.args.is_empty());
                // D169: 带成员实参表的引用是**类型别名**而非常量, 不试折常量。
                // 单段取本类常量; 多段先逐链接下钻到末段所属类体，再取常量。
                if all_links_plain && folded_tail.len() == 1 {
                    let member = &folded_tail[0].name;
                    if let Some(v) = self.class_member_constant(name, &inner, member, depth) {
                        return MangleType::NonType(v);
                    }
                    if args.is_empty() {
                        // D208: **无实参**的 `X::m` 形态是 parser 给「限定名常量」的写法
                        // (`template<…, wi::pt = wi::VAR>` 的默认、以及 `int_traits<T>::…`
                        // 折出来的那一份)。若 `X` 根本不是类型 (类 / 类模板 / 别名都不在),
                        // 它就只能是个**命名空间**, 于是这个节点与使用点手写的
                        // `Class("X::m")` 是同一个常量的两种书写 —— 统一成后者那一形,
                        // 「省略默认」与「写全默认」才是同一个类 ([temp.type]/1)。
                        // `X` 是类时**绝不动**: `typename X::type` 是依赖**类型**名
                        // ([temp.dep.type]/7), 塌成 `Class` 会绕过别名展开。
                        // G(opts-diagnostic): `X` 是**枚举 / 命名空间**时, `m` 可能是编译期
                        // 常量 (枚举器 / 命名空间常量), 应折成 `NonType` 值而非塌成 `Class` 名。
                        // `class_member_constant` 只查类内静态成员, 这里补查 `qualified_const_value`
                        // (走 `scope_consts`, 枚举器与命名空间常量都在内)。否则
                        // `std::array<T, (size_t)sarif_version::num_versions>` 的 N 折不出来 →
                        // 实例名缺 N → std::array 实例类 decl 不产出 → E0500 incomplete type。
                        let q = normalize_written_arg_text(name);
                        if let Some(v) = self.qualified_const_value(&format!("{q}::{}", member)) {
                            return MangleType::NonType(v);
                        }
                        if self.qualifier_is_not_a_type(name) && !q.contains(' ') {
                            return MangleType::Class(format!("{q}::{member}"));
                        }
                    } else if let Some(c) =
                        self.member_const_written_name(name, &inner, member, depth)
                    {
                        return c;
                    }
                }
                if folded_tail.len() > 1 {
                    if let Some(v) = self.class_member_chain_constant_filled(
                        name,
                        &inner,
                        &folded_tail,
                        depth + 1,
                    ) {
                        return MangleType::NonType(v);
                    }
                }
                // D375: 头段实参表里还嵌着**可解析**的限定类型链
                // (`poly_result<unsigned short, if_nonpoly<int>::type>`)。实例键 /
                // 特化匹配 / 类型解析必须看到同一个规范形态, 否则内层链已在缓存里
                // (`if_nonpoly<int,int,false>`), 外层却按**未解的文本**建键 ——
                // 实例永远对不上, 下游只能报 `cannot resolve qualified type-id`。
                // 只折**能折**的 (实例已建); 折不动就原样保留, 依赖边界不猜。
                if let Some(target) = self.resolve_type_chain(name, &inner, &folded_tail) {
                    return self.fold_arg(&target, depth + 1);
                }
                // D(genmatch-trait) +D235/D442c: 头段是**普通类** (不是模板实例) 时,
                // 上面那条实例链必然落空 (`instance_class_of` 只认模板实例), 但
                // `Owner::member` 的别名目标就在 `member_typedefs` / 基类链里 ——
                // 与 `nested_type_name_through_registry` 的 D442c 那一格**同一座**
                // 查表 ([`Self::find_plain_class_alias`])。
                //
                // 缺这一格的后果是**同一个特化两枚实体** ([temp.type]/1): 字段/形参
                // 类型写成 `T::value_type` 时键停在 `…_nofree_string_hash_value_type`,
                // 而实参表达式那一侧已折成 `const char *` 得到 `…_p_c_char` ——
                // sema 报 `invalid initialization of reference of type 'const
                // __dcc_template_std_pair_nofree_string_hash_value_type_int &' from
                // expression of type '__dcc_template_std_pair_p_c_char_int'` (genmatch)。
                //
                // 只处理**单段、不带实参**的尾巴 (`T::value_type` 这一形); 多段链
                // 的头段换成别名后还要继续解析, 那属于链走查, 不在身份折叠里复制。
                if all_links_plain && folded_tail.len() == 1 {
                    let member = folded_tail[0].name.clone();
                    if let Some(target) =
                        self.find_plain_class_alias(name, &member, &mut Vec::new(), 0)
                    {
                        return self.fold_arg(&target, depth + 1);
                    }
                }
                MangleType::TplMember {
                    name: name.clone(),
                    args: inner,
                    tail: folded_tail,
                }
            },
            // D2xx: 折叠与「补齐省略的默认实参」必须在**同一道**前置处理里完成:
            // `fold_args` 是 key / 特化匹配 / 实例命名 / typedef 展开共用的唯一入口
            // (见本函数文档), 嵌套 template-id 的元数只有在这里归一, 三条下游才
            // 不会各拿一份口径 (`S<false>` 与 `S<false,true>` 必须是同一个类)。
            MangleType::Template { name, args } => MangleType::Template {
                // D(sp): 头段名先过 [`Self::canonical_name`] 的**唯一前缀**归一闸。
                // 同一个模板在类体内书写点 (`namespace wi` 里写裸名 `extended_tree`) 与
                // 类外/别处书写点 (`wi::extended_tree`) 是**同一个实体** ([temp.type]/1),
                // 但 `instantiated_class_name` 把 `::` 拍平成 `_` 之后会得到两枚不同的
                // 实例名 (`__dcc_template_extended_tree_…` vs
                // `__dcc_template_wi_extended_tree_…`), 于是
                // `generic_wide_int<extended_tree<N>>` 与
                // `generic_wide_int<wi::extended_tree<N>>` 成了两个类型, 引用绑定直接
                // `invalid initialization of reference …` (实测 spellcheck.cc)。
                // 归一只走既有真源 (声明侧唯一非空前缀才改, 歧义/零条原样返回),
                // 不新增第二条口径, 也不按裸名猜属主。
                name: self.canonical_name(name),
                args: self.fill_template_id(name, &self.fold_args_inner(args, depth), depth),
            },
            // D87: 折叠保持类型身份 —— 所指 cv 跟着一起折。
            MangleType::Pointer { to_cv, to: t } => {
                MangleType::ptr_cv(*to_cv, Box::new(self.fold_arg(t, depth + 1)))
            },
            MangleType::Reference { to_cv, to: t } => {
                MangleType::lref_cv(*to_cv, Box::new(self.fold_arg(t, depth + 1)))
            },
            // D311: 折叠保持引用**类别** —— 少了这一臂, `T&&` 的实参会在这里被
            // 原样 clone 走下面的兜底支, 折叠只发生到一半 (所指里的别名没折)。
            MangleType::RvalueReference { to_cv, to: t } => {
                MangleType::rref_cv(*to_cv, Box::new(self.fold_arg(t, depth + 1)))
            },
            MangleType::Array(t, n) => MangleType::Array(Box::new(self.fold_arg(t, depth + 1)), *n),
            MangleType::ArrayDyn(t, sz) => {
                MangleType::ArrayDyn(Box::new(self.fold_arg(t, depth + 1)), sz.clone())
            },
            MangleType::VariadicPack(p) => MangleType::VariadicPack(self.fold_args_inner(p, depth)),
            MangleType::Function { ret, params } => MangleType::Function {
                ret: Box::new(self.fold_arg(ret, depth + 1)),
                params: self.fold_args_inner(params, depth),
            },
            // D317: 折叠保持顶层 cv。
            MangleType::Qualified { cv, to: t } => {
                MangleType::qualified(*cv, Box::new(self.fold_arg(t, depth + 1)))
            },
            // [temp.dep.constexpr]: 依赖子式的叶子先折 (逐级代入实例常量), 全部
            // 叶子都成了 `NonType` 才能求运算值; 否则保留结构 (下一次再试)。
            MangleType::NtExpr(op, operands) => {
                let inner = self.fold_args_inner(operands, depth);
                if *op == NtOp::IsStandardLayout {
                    if let Some(v) = match inner.as_slice() {
                        [ty] => self.standard_layout_type(ty, 0),
                        _ => None,
                    } {
                        return MangleType::NonType(i64::from(v));
                    }
                    return MangleType::NtExpr(*op, inner);
                }
                if let Some(v) = eval_nt_expr(*op, &inner) {
                    return MangleType::NonType(v);
                }
                MangleType::NtExpr(*op, inner)
            },
            // [temp.arg.nontype]: 裸标识符形态的非类型模板实参。parser 的实参
            // 分支上下文无关, `vec<int, CAP>` 里的 `CAP` 不当场是字面量就整体
            // 进类型分支编成 `Class("CAP")`; 当它绑到模板的非类型形参时其实
            // 是编译期常量的名字。无歧义时还原成值, 否则保留 `Class` 形态。
            MangleType::Class(n) => {
                // D208: parser 的 token 拼接会把 `wi :: VAR` 这种书写带进 `Class` 名里
                // (D204 只归一了**特化声明**那一侧)。同一个名字的两种拼写必须是同一个
                // 键, 否则「同一个类」在这里裂成两份实体。归一后仍含空白的
                // (`unsigned int` / 依赖名) 一律不动, 与 D204 的 `normalize_written_arg_text`
                // 同一判据。
                let norm = normalize_written_arg_text(n);
                let n: &str = if !norm.is_empty() && !norm.contains(' ') && &norm != n {
                    &norm
                } else {
                    n.as_str()
                };
                // D(opts-diagnostic): elaborated-type-specifier 的 tag 关键字 (`class `
                // / `struct ` / `enum ` / `union `) 只是语法修饰, 不进类型身份。
                // parser 把 `coord<class canvas>` 的实参原样存成 `Class("class canvas")`,
                // 不剥的话实例名被铸成 `__dcc_template_text_art_size_class canvas`
                // (含 C 标识符非法的空格), `get_size` 按值返回它 ⇒
                // `cannot convert '...size_class canvas' to 'unsigned long'`。
                // 复用 sema 的唯一真源 elaborated_tag_name, 只剥这四种前缀,
                // 不泛化去空白 (D208 那层仍管空白归一)。
                let bare_tag = crate::cpp::sema::elaborated_tag_name(n);
                let n: &str = bare_tag.unwrap_or(n);
                // D235 [difflib]/1 + [temp.arg.type]: 限定名指向**成员 typedef** 时,
                // 它指的就是那个目标类型 —— `va_heap::default_layout` 与 `vl_ptr`
                // 是同一个类型, 不是两个。别名不参与身份判定的后果不是报错而是
                // **同一个类两份实体**: 使用点 `vec<char*>` 的默认实参代入 `A` 后停在
                // `va_heap::default_layout`, 实例键按别名算, 而偏特化
                // `vec<T, va_heap, vl_ptr>` 按目标书写 ⇒ 第三段 concrete 名不等,
                // 偏特化永不匹配。症状两套: `base class
                // '__dcc_template_vec_p_char_va_heap_va_heap_default_layout' is
                // incomplete` (实测 generator 16/26 TU 首错) 与 `member not found`。
                // 目标自身可能又是别名、又是省略了默认实参的 template-id, 因此
                // **回到本函数**再折一次 (`depth + 1`, 自指环由 MAX_FOLD_DEPTH 兜住)。
                if n.contains("::") {
                    if let Some(target) = self.member_typedefs.get(n).cloned() {
                        return self.fold_arg(&target, depth + 1);
                    }
                    // D(genmatch-trait) +D442c: 成员别名可能是**继承来的** ——
                    // `nofree_string_hash : typed_noop_remove<const char *>` 的
                    // `value_type` 不在 `member_typedefs` (那张表按「声明它的那个类」
                    // 记账), 只有沿基类链问才能拿到目标。不折的后果是同一个特化
                    // 两枚实体 ([temp.type]/1): 键停在 `pair<nofree_string_hash_
                    // value_type,int>`, 而实参表达式那一侧已折成 `const char *`
                    // 得到 `pair<p_c_char,int>`, sema 报 `invalid initialization of
                    // reference of type … from expression of type …` (genmatch)。
                    // 与 `nested_type_name_through_registry` 的普通类那一格
                    // **同一座**查表 ([`Self::find_plain_class_alias`])。
                    if let Some((head, member)) = n.rsplit_once("::") {
                        if !head.is_empty()
                            && !member.is_empty()
                            && !member.contains('<')
                            && !head.contains('<')
                        {
                            if let Some(target) =
                                self.find_plain_class_alias(head, member, &mut Vec::new(), 0)
                            {
                                return self.fold_arg(&target, depth + 1);
                            }
                        }
                    }
                }
                // D291 [dcl.typedef]/1: 命名空间作用域的 typedef / using 名与它命名的
                // 类型是**同一个类型**, 所以它作为模板实参时也必须按目标参与身份判定 ——
                // 与上面 D235 对成员 typedef 做的事逐字同构, 只是这张表的键是命名空间
                // 作用域名。不折的后果不是报错而是「同一个特化两枚实体」: 实测
                // `gcc/rtl.h:2273` 的 `typedef pair <rtx, machine_mode> rtx_mode_t`,
                // 显式特化按**别名**书写 (`template <> struct int_traits <rtx_mode_t>`,
                // `rtl.h:2280`), 而使用点在 `wi::get_precision<T>` 的体里, T 已被代入成
                // **目标** `pair<...>` ⇒ 两个键不等, 那一枚特化永远匹配不上,
                // `undeclared tpl static access: get_precision` (generator 18/34 TU 榜首)。
                // 反过来的书写 (特化写目标 / 使用点给别名, `/tmp/d291/b4.cpp`) 同样裂开。
                //
                // 歧义判据与 D204 的 `canonical_type_arg_name` 同源 (真源是
                // `type_name_prefixes`: 一个裸名在本 TU 里见过的命名空间前缀集合),
                // 但**口径要放宽到含 `""`**: 那里是「把裸名改写成一个限定名」, 全局书写
                // 本来就不必改; 这里是「裸名敢不敢按别名折」, 唯一前缀 (哪怕那就是全局)
                // 就够了。零条 (`type_aliases` 只有短名回退键) 或多条 (跨命名空间同名
                // 别名) 一律不折 —— 短名键是先登记者赢, 拿它折叠就是静默错类型。
                // 形参名是依赖名 ([temp.dep.type]), 一律不动。
                let bare_prefix_unique =
                    matches!(self.type_name_prefixes.get(n).map(|v| v.len()), Some(1));
                // D(cross-ns-alias): 裸名的「唯一类链」与别名目标一致时, 前缀表
                // 里的**歧义**只是「同名的别名与类分处两个作用域」, 不是两个类型 ——
                // 把这类裸名也折到唯一类链上, 使它与已经写成限定形的使用点同一身份。
                // 实测 `typedef omp_addr_tokenizer::omp_addr_token omp_addr_token;`
                // 之后: 头文件里 `vec<omp_addr_token *>` (裸名) 得到
                // `vec<omp_addr_token*>` 实例, 而 `using namespace omp_addr_tokenizer;`
                // 的使用点写成限定形得到 `vec<omp_addr_tokenizer::omp_addr_token*>`
                // 实例; 两枚实例在 `va_heap::release (vec<…>*&)` 处引用绑定失败
                // (`cannot bind non-const lvalue reference …`, c/c-typeck.cc)。
                // 只放行「别名目标就是那条唯一类链」的形; 目标不是类 (同名的
                // `typedef int X;`) 或链与目标不同 (真是两个类) 一律不折。
                let alias_names_the_unique_class = self.type_aliases.get(n).is_some_and(|t| {
                    matches!(t, MangleType::Class(c)
                        if c.contains("::")
                            && self.unique_class_chain(n).as_deref() == Some(c.as_str()))
                });
                let may_fold = if n.contains("::") {
                    self.type_aliases.contains_key(n)
                } else {
                    (bare_prefix_unique && self.type_aliases.contains_key(n))
                        || alias_names_the_unique_class
                };
                if may_fold && !self.formal_param_names.contains(n) {
                    let target = self.type_aliases[n].clone();
                    // 自指别名 (`typedef struct S S;` 这一形: 目标就是这个名字自己)
                    // 折了不改变身份, 却要把「别名 ↔ 目标」的环交给深度上界去兜 ——
                    // 直接不动它, 保持原书写。
                    if !type_mentions_name(&target, &[n.to_string()]) {
                        if std::env::var("DCC_TPL_DEBUG").is_ok() {
                            eprintln!("[tpl] d291 fold-alias {} -> {}", n, type_key(&target));
                        }
                        return self.fold_arg(&target, depth + 1);
                    }
                }
                if n.contains("::") {
                    // D595: 限定名 `Scope::name` 的**常量身份**。
                    // `resolve_bare_nttp_name` 明确不答限定名 (那张表跨所有普通类找同名常量,
                    // 拿它答 `wi::VAR` 会把别的类里同名常量的值安上来 = 静默错值), 于是特化
                    // 模式里手写的 `O::B` 永远是「一个名字」, 而使用点代入后折出来的是「一个数」
                    // —— 一侧名一侧数, 偏特化永不匹配。实测命名空间那一形 (`wi::VAR_PRECISION`)
                    // 之所以看着绿, 是因为两侧都停在**同一个书写名**上碰巧相等; 把外层作用域换成
                    // 一枚类 (`struct O { enum E { A, B }; … }`) 那份运气就没了。
                    // 现在两侧都归到值: 键与实例类名因此与书写形态无关 ([temp.type]/1)。
                    if let Some(v) = self.qualified_const_value(n) {
                        return MangleType::NonType(v);
                    }
                }
                match self.resolve_bare_nttp_name(n) {
                    Some(v) => MangleType::NonType(v),
                    // D204 ([temp.type]/1: 「同一个特化」的判据是**补全后的实参表**, 而一个
                    // 类类型实参的身份是那个类, 不是它的书写方式): 把裸名实参归一到它唯一的
                    // 命名空间限定名。真源是 `type_name_prefixes` (命名空间作用域的类 /
                    // typedef / using 名, 由 `index_plain_class` / `index_type_alias` 记下),
                    // 归一规则与 `canonical_name` 对**模板名**做的事逐字同构, 也只有那一条
                    // 规则能成立时才动手: 前缀不止一个、名字是模板形参 (依赖名)、名字本来就
                    // 写成了限定形 —— 一律原样保留。
                    //
                    // 不做这一步的后果不是报错而是**同一个类两个实体**: 特化在 `namespace ns`
                    // 内声明成 `tr<X>` (登记 `specific_args=[Class("X")]`), 类外定义与使用点
                    // 在 ns 外只能写 `ns::tr<ns::X>` (`[Class("ns::X")]`), 两个 `type_key`
                    // 不同 ⇒ 特化匹配落空 (`unknown class 'ns::tr<ns :: X>'`) 且实例名
                    // (`__dcc_template_tr_X` vs `__dcc_template_tr_ns_X`) 各算一份布局。
                    None => match self.canonical_type_arg_name(n) {
                        Some(c) => MangleType::Class(c),
                        // [dcl.type.elab]: 已剥掉的 tag 不参与类型身份, 保底分支也不能把
                        // **原拼写**带回去。带回去时同一个类在实参位上留下两种拼写
                        // (`struct X` / `X`), 一旦它们经不同路径绑到同一枚函数模板形参,
                        // `deduced_for` 的逐字相等就把它判成「推导冲突」, 整族候选被剔除。
                        // 实测 `gcc/c/c-decl.cc:4137` 的 `vec_safe_push (label_vars->gotos, g)`:
                        // vector 元素来自 `typedef struct c_goto_bindings *c_goto_bindings_p`
                        // (目标保留 `struct ` 前缀), 实参 `g` 的声明类型是裸 `c_goto_bindings *`
                        // ⇒ `T` 两次绑定同键不同拼写 ⇒
                        // `no matching function for call to 'vec_safe_push(…)': all template
                        // candidates were excluded`。
                        None if bare_tag.is_some() => MangleType::Class(n.to_string()),
                        None => ty.clone(),
                    },
                }
            },
            // D317 [temp.arg.type]/4 + [temp.type]/1: **`decltype(expr)` 写在实参位上
            // 不是「一个待定类型」, 而是它所表示的那个类型** —— 与 D235 (成员 typedef)
            // 和 D291 (命名空间别名) 逐字同构: 别名换了写法, 类型没换, 于是身份也不许换。
            // 不折的后果正是 `is_same<int, decltype(c)>` 选不中 `<T,T>` 那一支: 书写形
            // `int` 键成 `int`, decltype 形键成 `decltype_c`, 两段不等 ⇒ 退到主模板
            // (静默 `value = false`)。
            //
            // 答案取自**节点自己** ([`crate::cpp::mangle::DeferredDecltype::denoted`]):
            // 预折一趟 (`native::prefold_decltype_arguments`) 在操作数的声明点作用域里
            // 把它折好记在共享的 `Rc` 上。本函数因此既不需要词法作用域 (它手上只有实参
            // 表, 本来也没有), 也不必区分谁在调用 —— 实例化键、偏特化匹配、实例命名、
            // AST 类型替换、sema 的实例查找**全部**经过这一道, 于是两侧必然同键。
            // 记不上的一律**原样保留** (与 D204/D291 的「歧义不动」同一姿态): 那是诚实的
            // 不匹配 (traits 落到主模板, 断言如实判假), 而任何「猜一个类型」都会让同一个
            // 特化拿到两枚实体名 (D170 红线), 比错值更坏。
            MangleType::DecltypeOf(d) => match d.denoted() {
                Some(t) => self.fold_arg(&t, depth + 1),
                None => ty.clone(),
            },
            other => other.clone(),
        }
    }

    /// 把一个**裸名**模板实参解析成编译期常量值 (仅在没有歧义时)。
    ///
    /// 命中条件: `name` 既不是已登记的普通类 / 类模板 / typedef 别名 (否则它
    /// 是合法的类型实参, 绝不能折成值), 又**唯一**地出现在某个普通类的
    /// `static const` 常量表里。不满足任一条件返回 `None`, 保持原
    /// `MangleType::Class(name)` 形态 (与引入本函数前逐字节一致)。
    ///
    /// GCC libcpp `include/rich-location.h` 的
    /// `semi_embedded_vec <location_range, STATICALLY_ALLOCATED_RANGES>` 里
    /// `STATICALLY_ALLOCATED_RANGES` (`static const int`) 即走这条路: 它是
    /// 非类型实参 (需折叠成值), 而 `location_range` 是类型实参 (保持 `Class`)。
    fn resolve_bare_nttp_name(&self, name: &str) -> Option<i64> {
        // D208: 本函数的名字就是它的适用域 —— **裸名**。限定名 (`wi::VAR`) 的作用域
        // 已经写在名字里, 而下面这张表是「跨所有普通类找同名常量」的口径: 用它回答
        // 限定名会把**别的类**里同名常量的值安到 `wi::VAR` 头上 (静默错值)。
        // D208 的具名常量折叠恰恰会产出 `Class("wi::VAR")` 这一形 (与使用点手写同构),
        // 所以这条护栏从「防御」升格为「必需」。限定名的正确取值路径是
        // `class_member_constant` (按 `X::m` 的 X 找那个类), 找不到就保持名字身份。
        if name.contains("::") {
            return None;
        }
        let short = short_name(name);
        // 是类型 / 模板 / 别名 → 这是类型实参, 不折叠。
        if self.plain_classes.contains_key(name) || self.plain_classes.contains_key(short) {
            return None;
        }
        if self
            .templates
            .iter()
            .any(|t| t.name == name || t.name == short)
        {
            return None;
        }
        if self.type_aliases.contains_key(name) || self.type_aliases.contains_key(short) {
            return None;
        }
        // 在所有普通类的常量表里找 `short`, 要求唯一命中 (多类同名常量无法定夺)。
        let mut found: Option<i64> = None;
        for info in self.plain_classes.values() {
            for (n, v) in &info.consts {
                if n == short {
                    if found.is_some() {
                        return None;
                    }
                    found = Some(*v);
                }
            }
        }
        found
    }
}

/// 常量折叠 / 继承链上溯的深度上限 (防御性: 递归型 traits 不能把编译器带进环)
const MAX_FOLD_DEPTH: u32 = 8;
const MAX_RAW_TYPE_DEPTH: u32 = 64;

/// D592: 按需算一条 template-id 的类体时, 嵌套层数的上限 (见
/// [`TemplateRegistry::instance_class_of`] 的环预算那一段)。
///
/// 刻度取 8, 与 [`MAX_FOLD_DEPTH`] 同一档: 两条预算量的是同一件事的两层 —— 一条链的
/// 实参里再套一条链, 每一层都要先把内层的类体算出来。真实语料最深的形是
/// `poly_coeff_traits<C, int_traits<C>::precision_type>::init_cast<long>::type`
/// (两层), 留出一倍余量。
const MAX_ON_DEMAND_PLAN: u32 = 8;

thread_local! {
    /// [`MAX_ON_DEMAND_PLAN`] 的当前读数。注册表本身不是 `Sync` 友好的 (它在一次
    /// 单态化里被反复借出), 所以刻度放在线程局部, 而不是往结构里塞一个可变字段。
    static ON_DEMAND_PLAN: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// D592: 一条 template-id 的**实例化决定** —— 由
/// [`TemplateRegistry::plan_class_inst`] 产出, `instantiate_class` 与链的按需解析
/// ([`TemplateRegistry::instance_class_of`]) 共用同一份, 于是「特化怎么选」不存在两套。
struct InstPlan {
    /// 实例缓存键: `key_for(主模板名, 该臂最终实参表)` —— 三臂同一个口径。
    key: String,
    /// 该臂的最终实参表 (全/偏特化 = 补齐后的调用实参, 主模板 = `resolve_args` 的产物)。
    resolved: Vec<MangleType>,
    /// 实例体 (偏特化与主模板那一臂已过 `finish_inst` 收尾)。
    inst: CppDecl,
    /// 记账用的实例名。`None` = 这一臂不产类名 (全/偏特化体不是类) ⇒ 三条账都不记。
    inst_name: Option<String>,
    /// 写进 [`TemplateRegistry::instance_dep_params`] 的形参名表 (`D440`)。
    /// `None` = 全特化那一臂 (体已具体, 没有代入缺口要判依赖)。
    dep_params: Option<Vec<String>>,
    /// 参数包摊平失败的原因 (`D185`) —— 只读那一半算不出来, 交调用方记账。
    pack_expand_error: Option<String>,
    /// 缓存里已有这份产物 ⇒ 调用方**既不再记账也不再插** (与修前逐字同行为)。
    from_cache: bool,
}

impl InstPlan {
    /// 缓存命中那一支: 只带键与体, 账由**第一次**建它的那趟记 (不会重放)。
    fn cached(key: String, inst: CppDecl, resolved: &[MangleType]) -> InstPlan {
        InstPlan {
            key,
            resolved: resolved.to_vec(),
            inst,
            inst_name: None,
            dep_params: None,
            pack_expand_error: None,
            from_cache: true,
        }
    }
}

/// 把类体里的**模板形参**按名->实参代入 (常量求值用)。两个位置必须同时代入:
/// - 基类子句 (`: integral_constant<bool, v>` 里的 `v` 还是形参名, 不代入就
///   匹配不到已登记的实例);
/// - 静态数据成员的类内初值 (`static const T value = v;` 的 `v`)。这一项是
///   libstdc++/libc++ 里 `integral_constant<T, v>::value` 的**唯一**取值路径:
///   不代入则初值是个裸形参名, 折不出常量, 所有继承它的 traits 都得不到 `value`。
fn substitute_class_consts(
    c: &crate::cpp::parser::ClassDecl,
    params: &[String],
    args: &[MangleType],
) -> crate::cpp::parser::ClassDecl {
    let mut out = c.clone();
    // D179: 与主实例化路径共用同一份基类代入, 不再各写一半。
    out.bases = substitute_base_specs(&out.bases, params, args);

    for m in &mut out.members {
        if let CppDecl::MemberVar {
            init: Some(old), ..
        } = m
        {
            let sub = substitute_expr(old, params, args);
            *old = sub;
        }
    }
    out
}

/// D179: 基类子句里「整串等于模板形参名」的依赖基类换成实参那个类 —— 这条判据与
/// [`substitute_init_id`] 是同一句话 ([temp.dep.type]/9: 依赖名在实例化语境里成真),
/// 两处各自书写是因为**落点的 AST 形状不同** (见下面的说明), 不是因为规则有两份。
fn substitute_class_param_spelling(name: &str, params: &[String], args: &[MangleType]) -> String {
    match params
        .iter()
        .position(|p| *p == name)
        .and_then(|i| args.get(i))
    {
        Some(MangleType::Class(cn)) => cn.clone(),
        _ => name.to_string(),
    }
}

/// D425: mem-initializer-id 的实参代入 —— 与 D179 的基类子句同一条依赖名规则, 但落点不同。
///
/// [class.base.init]/9 把 `: storage(x)` 认成**基类子句**, 前提是 id 在实例化语境里指那枚
/// 类; 旧写法只对 `BaseSpec::name` 代入, id 留在形参名上, 于是下游那条按**符号名**比对的
/// 通道两头都比不中, 整条子句被**静默丢弃**、基类退回默认构造 —— 实测 `gcc/wide-int.h` 的
/// `wi::fits_uhwi_p` (/tmp/d425/wi.cpp) 交 `0` 而 g++ 交 `1`。
///
/// 为什么不能直接共用 [`substitute_class_param_spelling`]: 基类子句有结构化的
/// `BaseSpec::template_args` 位置来承载「实参本身是类模板特化」(`: vec<T>` 代入后写成
/// 名字 `vec` + 实参表), 而 mem-initializer-id 只是一个字符串 —— parser 的
/// `parse_ctor_init_list` 用 `expect_qualifiable_ident` 收 id, 结构上带不了 `<…>`。
/// 所以特化那一支在这里必须摊成这枚特化的**登记名公式** [`instantiated_class_name`],
/// 与注册表给它的类名同源 (`generic_wide_int<wide_int_ref_storage<false,true>>` 的
/// `storage` → `__dcc_template_wide_int_ref_storage_n0_n1`), 于是 sema 侧那条
/// `resolve_base_class` 的 D268 全局按名兜底能把它认出来并与 `info.bases` 里的 ClassId 对上。
///
/// 标量 / 非类型 / 引用实参不能当类名 ([class.derived]/2): 原样返回, 让 sema 那遍如实报出
/// 「没有这个字段」而不是悄悄丢掉一条子句。
fn substitute_init_id(name: &str, params: &[String], args: &[MangleType]) -> String {
    let Some(arg) = params
        .iter()
        .position(|p| *p == name)
        .and_then(|i| args.get(i))
    else {
        return name.to_string();
    };
    match arg {
        MangleType::Class(cn) => cn.clone(),
        MangleType::Template { name: tn, args: ta } => instantiated_class_name(tn, ta),
        _ => name.to_string(),
    }
}

/// D179: 基类子句的实参代入 —— **依赖基类** ([temp.dep.type]/9) 的唯一消解点。
///
/// `template <typename storage> class generic_wide_int : public storage` 的基类名
/// 在定义期不是类 (sema 侧按依赖名跳过, 见 `Sema::is_dependent_base_name`), 只有
/// 实例化时把实参代进 `BaseSpec::name` 才成真基类 (`generic_wide_int<hp_width>` 的
/// 基类就是 `hp_width`)。旧写法两条实例化路径都对基类 `clone()` —— 名字停在形参上,
/// 实例类于是**没有基类子对象**, 而成员访问与 `sizeof` 都按继承算 (GCC 树里
/// `gcc/wide-int.h:775` 一族正是这个形状: generator 24/26、gcc/cp 37/41 只 TU 首错)。
///
/// 两条路径 (`substitute_decl` / `substitute_class_consts`) 共用这一份, 免得留下
/// 「一条改了另一条没改」的半态。
fn substitute_base_specs(
    bases: &[crate::cpp::parser::BaseSpec],
    params: &[String],
    args: &[MangleType],
) -> Vec<crate::cpp::parser::BaseSpec> {
    bases
        .iter()
        .map(|b| {
            let mut nb = b.clone();
            if let Some(i) = params.iter().position(|p| *p == nb.name) {
                match args.get(i) {
                    // 实参是普通类名 (`wrapper<Real>` 的 `storage` = `Real`)
                    //
                    // D236 的界线: 只有基类**写成裸名**时这个名字才可能指一个类型
                    // 形参 (或 M51 追加的注入类名), 才允许换成它绑定的类。写成
                    // `vec<…>` 的是 **template-id** ([temp.names]/1), 它指**主模板**,
                    // 而 [class.name]/2 的注入类名恰恰是「不带实参表时」才指本特化。
                    // 旧实现无条件替换, 于是偏特化体里的
                    // `struct vec<T, va_heap, vl_ptr> : public vec<T, va_heap, vl_embed>`
                    // 的基类模板名 `vec` 被换成**本特化自己的实例名**, 下游
                    // `instantiated_class_name` 再按实参表加一层前缀, 得到一个从未定义
                    // 的双层名字:
                    // `base class '__dcc_template___dcc_template_vec_p_char_va_heap_vl_ptr_p_char_va_heap_vl_embed' not found`
                    // (实测 /tmp/d233/v3.cpp —— 默认实参写成裸 `vl_ptr` 也照样复现, 与
                    // D235 的 typedef 折叠无因果关系)。
                    Some(MangleType::Class(_)) => {
                        if b.template_args.is_none() {
                            nb.name = substitute_class_param_spelling(&nb.name, params, args);
                        }
                    },
                    // 实参本身是类模板特化 (`: Base<T>` 实例化后是 `Base<int>`):
                    // 名字取模板名, 实参表由下面统一代入。
                    Some(MangleType::Template { name, args: ta }) => {
                        nb.name = name.clone();
                        nb.template_args
                            .get_or_insert_with(Vec::new)
                            .extend(ta.clone());
                    },
                    // 标量 / 非类型 / 引用实参不能当基类 ([class.derived]/2 要求完整
                    // 类类型): 保留原名, 让既有的「base class not found」如实报出。
                    _ => {},
                }
            }
            if let Some(ta) = &mut nb.template_args {
                *ta = ta
                    .iter()
                    .map(|t| substitute_type(t, params, args))
                    .collect();
            }
            nb
        })
        .collect()
}

/// 折叠一个类体的编译期常量、基类子句与标准布局所需事实
fn plain_class_info(c: &crate::cpp::parser::ClassDecl) -> PlainClassInfo {
    let mut info = PlainClassInfo::default();
    let mut layout = PlainClassLayout {
        is_union: c.is_union,
        ..PlainClassLayout::default()
    };
    for b in &c.bases {
        info.bases
            .push((b.name.clone(), b.template_args.clone().unwrap_or_default()));
        layout.has_virtual_base |= b.is_virtual;
    }
    if collect_plain_class_layout(&c.members, c, &mut layout) {
        info.layout = Some(layout);
    }
    collect_class_consts(&c.members, &mut info.consts);
    collect_member_names(&c.members, &mut info.member_names);
    // [class.conv.fct]/1: 转换函数的转换目标就是 `CastTo` 携带的那枚类型 (parser 的
    // `parse_operator_name` 已按转型的目标建好这一位); 只需零形参的那一形 ——
    // `operator T (...)` 在 C++ 里不存在可调用的实参 (转换函数不接受形参)。
    for m in &c.members {
        if let CppDecl::OperatorFn {
            op: crate::cpp::mangle::Operator::CastTo(target, _),
            params,
            ..
        } = m
        {
            if params.is_empty() {
                info.conv_targets.push(target.clone());
            }
        }
    }
    info
}

fn collect_plain_class_layout(
    members: &[CppDecl],
    class: &ClassDecl,
    layout: &mut PlainClassLayout,
) -> bool {
    let mut complete = true;
    for member in members {
        match member {
            CppDecl::Template { decl, .. } => {
                complete &= collect_plain_class_layout(std::slice::from_ref(decl), class, layout);
            },
            CppDecl::MemberVar {
                ty,
                is_static: false,
                ..
            } => layout
                .fields
                .push((ty.clone(), crate::cpp::parser::member_decl_access(class, member))),
            CppDecl::MemberFn { is_virtual, .. }
            | CppDecl::OperatorFn { is_virtual, .. }
            | CppDecl::Dtor { is_virtual, .. } => layout.has_virtual_fn |= *is_virtual,
            CppDecl::Opaque(_) | CppDecl::AnonAggr { .. } => complete = false,
            _ => {},
        }
    }
    complete
}

/// 类体引入的成员名 ([temp.deduct]/8 只问“有没有这个成员”)。
fn collect_member_names(members: &[CppDecl], out: &mut Vec<String>) {
    for m in members {
        match m {
            CppDecl::Typedef { name, .. } => out.push(name.clone()),
            CppDecl::Class(inner) => out.push(inner.name.clone()),
            CppDecl::MemberVar { name, .. } | CppDecl::GlobalVar { name, .. } => {
                out.push(name.clone())
            },
            CppDecl::MemberFn { name, .. } => out.push(name.clone()),
            CppDecl::Enum { name, variants, .. } => {
                // 匿名 enum (`enum { value = 1 }`) 本身不引入类名, 但枚举量引入
                if !name.is_empty() && name != "_anon" {
                    out.push(name.clone());
                }
                out.extend(variants.iter().map(|(n, _)| n.clone()));
            },
            CppDecl::Template { decl, .. } => {
                if let CppDecl::Class(inner) = &**decl {
                    out.push(inner.name.clone());
                }
                // D169: 成员**别名模板** (`template<typename...> using type = ...`)
                // 同样引入类作用域成员名, 「有没有这个成员」的问答必须看得见它。
                if let CppDecl::Typedef { name, .. } = &**decl {
                    out.push(name.clone());
                }
            },
            _ => {},
        }
    }
}

/// 类体成员里的整数常量: `enum { value = N }` 与 `static const/constexpr` 数据成员。
fn collect_class_consts(members: &[CppDecl], out: &mut Vec<(String, i64)>) {
    for m in members {
        match m {
            CppDecl::Enum { variants, .. } => {
                // 与 parser 的枚举求值同一规则: 首个无初值为 0, 之后递增;
                // 显式初值折不成字面量时不猜值 (跳过该枚举量)。
                let mut next: i64 = 0;
                for (name, init) in variants {
                    let v = match init {
                        Some(text) => match const_int_from_text(text) {
                            Some(x) => x,
                            None => continue,
                        },
                        None => next,
                    };
                    out.push((name.clone(), v));
                    next = v.saturating_add(1);
                }
            },
            // 类内**静态**数据成员: `static const int N = 7;` / `static constexpr bool
            // value = true;` (libstdc++ 的 `integral_constant<T, v>::value` 就长这样)。
            // 只有 static 的才是类作用域常量: 非静态成员的类内初值属于每个子对象的
            // 构造过程, 当常量用会让同一个 `value` 对所有实例返回同一个数。
            CppDecl::MemberVar {
                name,
                is_static: true,
                init: Some(init),
                // [class.bit]/4: 静态数据成员不能是位域, 这里恒为 None。
                bit_width: None,
                ..
            } => {
                if let Some(v) =
                    crate::cpp::cpp_const_eval::eval_cpp_const(init, &Default::default())
                {
                    out.push((name.clone(), v as i64));
                }
            },
            // 类体解析入口也可能拿到 namespace 作用域的常量声明 (`constexpr int k = 3;`),
            // 一并收下 (与静态成员同名时上面的分支优先命中)。
            CppDecl::GlobalVar {
                name,
                init: Some(init),
                ..
            } => {
                if let Some(v) =
                    crate::cpp::cpp_const_eval::eval_cpp_const(init, &Default::default())
                {
                    out.push((name.clone(), v as i64));
                }
            },
            _ => {},
        }
    }
}

/// 枚举量初值文本 -> 整数。parser 已把可折叠的初值 (`square(3)` / 已登记常量)
/// 改写成字面量, 故这里只认字面量与 bool 字面量（含 `u`/`l` 后缀）。
///
/// 数字走 [`crate::cpp::const_text::parse_integer_literal_text`] 真源：旧实现是这四份
/// 复制中的一份, 只认 `0x` 与十进制, 于是 `0b101` / `0755` / `1'000` 的枚举量
/// 折不出值（旧行为是静默丢弃）。
fn const_int_from_text(s: &str) -> Option<i64> {
    let t = s.trim();
    match t {
        "true" => return Some(1),
        "false" => return Some(0),
        _ => {},
    }
    crate::cpp::const_text::parse_integer_literal_text(t).map(|v| v as i64)
}

/// 从形参/实参类型对中收集绑定 (形参名 → 实参类型)
/// 形如 `Class("T")` ↔ 实参 `Int`; `Pointer(Class("T"))` ↔ `Pointer(Int)` 递归
/// [temp.func.order] 用: 函数模板的形参类型表 (参与偏序的「函数类型」)。
fn fn_template_param_types(td: &TemplateDecl) -> Option<Vec<MangleType>> {
    if let Some(params) = &td.deduction_params {
        return Some(params.clone());
    }
    match &td.decl {
        CppDecl::FreeFn { params, .. }
        | CppDecl::Ctor { params, .. }
        | CppDecl::OperatorFn {
            class: None,
            params,
            ..
        } => Some(params.iter().map(|(_, t)| t.clone()).collect()),
        _ => None,
    }
}

/// [`patterns_accept`] 的形参表形态 (逐位匹配, 元数必须一致)。
fn patterns_accept(pat: &[MangleType], arg: &[MangleType], names: &[String]) -> bool {
    pat.len() == arg.len()
        && pat
            .iter()
            .zip(arg.iter())
            .all(|(p, a)| pattern_accepts(p, a, names))
}

/// 形参模式 `pat` 能否覆盖「唯一类型」`arg` ([temp.deduct.type] 的偏序用法)。
///
/// 与 [`collect_bindings`] 的区别: 那里匹配失败只意味着「这一位推不出绑定」,
/// 这里失败意味着**整个模式不容纳该类型** —— 偏序必须能区分 `int` 与 `long`、
/// `X<A>` 与 `Y<A>` 这类非依赖部分, 否则任意两个模板都会被判成互相特化。
fn pattern_accepts(pat: &MangleType, arg: &MangleType, names: &[String]) -> bool {
    match pat {
        // 模板形参: 容纳任意类型 (它就是「唯一类型」要代入的洞)。
        MangleType::Class(n) if names.iter().any(|x| x == n) => true,
        MangleType::Pointer { to: p, .. } => match arg {
            MangleType::Pointer { to: a, .. } => pattern_accepts(p, a, names),
            _ => false,
        },
        MangleType::Reference { to: p, .. } => match arg {
            MangleType::Reference { to: a, .. } => pattern_accepts(p, a, names),
            _ => false,
        },
        MangleType::RvalueReference { to: p, .. } => match arg {
            MangleType::RvalueReference { to: a, .. } => pattern_accepts(p, a, names),
            _ => false,
        },
        MangleType::Array(p, n) => match arg {
            MangleType::Array(a, m) => n == m && pattern_accepts(p, a, names),
            _ => false,
        },
        MangleType::ArrayDyn(p, _) => match arg {
            MangleType::ArrayDyn(a, _) => pattern_accepts(p, a, names),
            _ => false,
        },
        MangleType::Template { name, args } => match arg {
            MangleType::Template { name: an, args: aa } => {
                name == an && patterns_accept(args, aa, names)
            },
            _ => false,
        },
        MangleType::TplMember { name, args, tail } => match arg {
            MangleType::TplMember {
                name: an,
                args: aa,
                tail: at,
            } => {
                name == an
                    && patterns_accept(args, aa, names)
                    && tail.len() == at.len()
                    && tail
                        .iter()
                        .zip(at.iter())
                        .all(|(l, r)| l.name == r.name && patterns_accept(&l.args, &r.args, names))
            },
            _ => false,
        },
        MangleType::Function { ret, params } => match arg {
            MangleType::Function {
                ret: ar,
                params: ap,
            } => pattern_accepts(ret, ar, names) && patterns_accept(params, ap, names),
            _ => false,
        },
        MangleType::Complex(p) => match arg {
            MangleType::Complex(a) => pattern_accepts(p, a, names),
            _ => false,
        },
        // D317 [temp.deduct.type]: 模式侧的顶层 cv 必须逐位相等 —— `const int` 与
        // `int` 在类型身份上不同 ([basic.type.qualifier]/1), 只有形参名才容纳两者。
        MangleType::Qualified { cv: pc, to: p } => match arg {
            MangleType::Qualified { cv: ac, to: a } => pc == ac && pattern_accepts(p, a, names),
            _ => false,
        }, // 形参包 (以及未列出的依赖形态) 不参与偏序: 保守返回 false,
        // 调用方据此维持原选择顺序。
        MangleType::VariadicPack(_) => false,
        // 非依赖部分要求逐字一致。
        other => other == arg,
    }
}

/// [temp.deduct.call]/1 里「同一枚模板」那一问的名字一侧：书写上的前导 `::` 不改变
/// 所指的模板，除此之外不做任何归一（命名空间不同的两枚是两枚）。
fn strip_global_qual(name: &str) -> &str {
    name.strip_prefix("::").unwrap_or(name)
}

/// [temp.deduct.call]/1: P 是一枚模板 id 时，模式里**不依赖模板形参**的那些实参位
/// 必须与 A 逐字相合 —— 推导只负责给依赖位找绑定，不负责改写具体位。
/// `collect_bindings` 对具体位走 `_ => {}` 不否决，于是
/// `vec<T,A,vl_embed>*&` 也能对 `vec<char*,va_heap,vl_ptr>*&` 推导成功，抢在
/// `vec<T>*&` 那枚重载前面（gcc/vec.h:735 / :1772 两枚 `vec_alloc`），sema 随即报
/// `cannot bind … vl_embed *& to … vl_ptr *`。只在这里做可行性否决，形状读不出来时
/// 一律放行（保守），不替代 `collect_bindings` 的绑定职责。
pub(crate) fn nondependent_template_args_match(
    reg: &TemplateRegistry,
    pt: &MangleType,
    at: &MangleType,
    names: &[String],
) -> bool {
    match (pt, at) {
        (
            MangleType::Template {
                name: pn, args: pa, ..
            },
            MangleType::Template {
                name: an, args: aa, ..
            },
        ) if strip_global_qual(pn) == strip_global_qual(an) => {
            // 实参侧常省略尾部默认模板实参: `vec<char*, va_heap>` 省略的第三位是
            // `va_heap::default_layout` (= vl_ptr)。不补齐就 zip 短一截, 模式里那枚
            // 具体的 `vl_embed` 会被静默忽略 —— 504 那枚 `vec_alloc` 因此恒胜。
            // 与 `instantiate_class` / `normalize_template_id` 同一份默认实参表。
            // D(is-a): **模式侧同样要补**。`vec<T>` 的函数形参在语法上只写了两个实参,
            // 默认的 `heap_tag<T>` 只有在补齐后才出现在第二个比较位上; 旧代码只补齐
            // 实参侧, zip 只比到第一段, 于是 `vec<T>` 对 `vec<int, gc_tag<int>>` 也
            // 「匹配」, 同名重载 (`helper(vec<T>&)` / `helper(vec<T, gc_tag<T>>&)`) 里
            // 第一枚恒胜, 调用点随后绑不上 (print-rtl 的 DEFINE_DEBUG_VEC)。
            let pats_owned = reg.fill_template_id(pn, pa, 0);
            let pats = pats_owned.as_slice();
            let filled = reg.normalize_template_id(an, aa);
            for (x, y) in pats.iter().zip(filled.iter()) {
                if !type_mentions_name(x, names)
                    && !type_mentions_name(y, names)
                    && type_key(x) != type_key(y)
                {
                    return false;
                }
                if !nondependent_template_args_match(reg, x, y, names) {
                    return false;
                }
            }
            true
        },
        (MangleType::Pointer { to: a, .. }, MangleType::Pointer { to: b, .. }) => {
            nondependent_template_args_match(reg, a, b, names)
        },
        (MangleType::Reference { to: a, .. }, MangleType::Reference { to: b, .. })
        | (MangleType::RvalueReference { to: a, .. }, MangleType::RvalueReference { to: b, .. }) => {
            nondependent_template_args_match(reg, a, b, names)
        },
        (MangleType::Reference { to: a, .. }, _)
        | (MangleType::RvalueReference { to: a, .. }, _)
        | (MangleType::Qualified { to: a, .. }, _) => {
            nondependent_template_args_match(reg, a, at, names)
        },
        // [temp.deduct.type] 的结构化比较: 两枚**不同**的 template-id 之间没有推导
        // 关系 (类模板特化彼此是不同类型), 无论模式侧是否仍带形参。不加这一支时
        // `vec<T, heap_tag<T> >` 对 `vec<int, gc_tag<int> >` 只按外层模板名 `vec`
        // 相等就放行, T 照样推出来, 候选被选中; 随后的引用绑定才发现是两个类
        // (`cannot bind non-const lvalue reference …`, print-rtl 的 DEFINE_DEBUG_VEC)。
        (MangleType::Template { .. }, MangleType::Template { .. }) => false,
        _ => true,
    }
}

pub(crate) fn collect_bindings(
    pt: &MangleType,
    at: &MangleType,
    names: &[String],
    out: &mut Vec<(String, MangleType)>,
) {
    collect_bindings_at(pt, at, names, out, true)
}

/// [temp.deduct.call]/2 的**一次**数组→指针退化 (+ 元素 cv 搬进指针的所指)。
///
/// 只在实参层与「引用形参 ← 数组实参」那一支使用 (见 `collect_bindings_at`);
/// 模式侧本身是数组 (`T[I]`) 时原样返回, 由数组臂绑边界。
fn decay_array_once(at: &MangleType, pt: &MangleType) -> MangleType {
    if matches!(pt, MangleType::Array(..) | MangleType::ArrayDyn(..)) {
        return at.clone();
    }
    match at {
        MangleType::Array(elem, _) | MangleType::ArrayDyn(elem, _) => match &**elem {
            // [expr.prim.lit]/8: 字面量元素是 `const char`, 退化后是 `const char *`。
            MangleType::Qualified { cv, to } => MangleType::ptr_cv(*cv, to.clone()),
            other => MangleType::ptr(Box::new(other.clone())),
        },
        other => other.clone(),
    }
}

/// [`collect_bindings`] 的递归体; `top` 只对**调用实参那一层**为真。
///
/// D(is-a) [temp.deduct.call]/2/4: 「丢掉实参的顶层 cv」「数组→指针退化」都是
/// **实参 A 自己**那一层的规则, 不是子类型上的规则 —— 一旦进入结构分解
/// (`U *` 的 `U`、`T[I]` 的元素、`X<T>` 的实参位), 那些位置的 cv 属于类型身份,
/// 必须原样保留。旧实现每次递归都重跑一遍 `strip_fn_param_top_cv`, 于是
/// `U *` 对 `const X *` 时内层拿到的 `const X` 被剥成 `X` ⇒ `U = X`,
/// 实例形参成 `X *`, 绑不上 `const X *`
/// (`is_a<const rtx_insn*> (p)`, GCC `is-a.h` + print-rtl)。
fn collect_bindings_at(
    pt: &MangleType,
    at: &MangleType,
    names: &[String],
    out: &mut Vec<(String, MangleType)>,
    top: bool,
) {
    // D237 [temp.deduct.call]/1-2: 参与推导的是**表达式的类型**, 而对一个左值那是它
    // **所指对象的**类型 —— 引用只是别名, 不属于实参类型。所以形参**不是引用**时,
    // 实参类型的首层引用必须先剥掉再比结构。旧代码只写了反方向的两种剥法
    // (`Reference`↔`Reference`、`Reference`↔值), 而「值形参 ← 引用实参」这一支落进
    // `_ => {}` 什么都不绑, 于是
    // ```cpp
    // template<typename T, typename A> bool callee (const vec<T, A, vl_embed> *v, unsigned);
    // template<typename T, typename A> bool caller (vec<T, A, vl_embed> *&v, unsigned n)
    //   { return callee (v, n); }          // v 的声明类型是 `…* &`
    // ```
    // 推不出任何绑定 ⇒ 候选全体按「替换失败」剔除 ⇒
    // `no matching function for call to 'vec_safe_space(r_p_t_vec_p_char_heap_vl_embed, uint)'`
    // (GCC `gcc/vec.h:676` 的被调 + `:715` 的调用点; 实测 generator 22/26 TU 首错)。
    // 形参本身是引用 (`T&` / `const T&` / `T&&`) 时原样保留: 转发引用要让 `T` 吃掉
    // 引用的那一层依赖 A 带引用的形态, 现有行为不动。
    //
    // D311: 「是不是引用层」这一问与引用**类别**无关, 两支都要认 —— 只认 `Reference`
    // 的话, `T&&` 形参在推导里既不是「保留原样」也不是「剥一层再推」, 直接落进
    // `_ => {}` 什么都不绑, 于是 `f(0)` 对 `template<class T> f(T&&)` 推不出 `T`
    // (与 D237 那条「值形参 ← 引用实参」的空档同一形状)。
    let is_ref = |t: &MangleType| {
        matches!(t, MangleType::Reference { .. } | MangleType::RvalueReference { .. })
    };
    // D317 [temp.deduct.call]/4: 非引用形参按**表达式的类型**推导, 而左值到右值转换
    // 丢掉顶层 cv —— `const int c` 实参推 `T = int`, 不是 `const int`。形参本身是
    // 引用时原样保留 (转发引用要让 `T` 吃掉引用那一层)。
    let at_owned: MangleType = if !top || is_ref(pt) {
        // 递归层: 子类型结构原样比, 不再跑实参层的 cv 剥离 / 数组退化。
        at.clone()
    } else {
        let a = match at {
            MangleType::Reference { to, .. } | MangleType::RvalueReference { to, .. } => &**to,
            other => other,
        };
        let a = a.strip_fn_param_top_cv().clone();
        // [temp.deduct.call]/2: 形参不是引用时, 数组实参先做**数组→指针**转换
        // (标准转换参与推导)。引用形参不退化 —— 那是 `const char (&)[I]` 能从
        // 字符串字面量推出 `I` 的前提 (libcody `S2C (u8"…")` 全族的首错)。
        // 数组形参 (`T[I]` 自身) 同样不退化: 这一层递归来自上一层的引用形参,
        // 两侧都是数组形态才能由下面的数组臂绑出边界名。
        match a {
            MangleType::Array(elem, _) | MangleType::ArrayDyn(elem, _)
                if !matches!(pt, MangleType::Array(..) | MangleType::ArrayDyn(..)) =>
            {
                // [temp.deduct.call]/2 + [expr.prim.lit]/8: 字符串字面量的元素是
                // `const char`, 数组→指针转换把元素的**顶层 cv 搬进指针的所指**
                // (`const char *`), 不是丢掉它。旧写法 `ptr(elem)` 把
                // `make_pair (n, "…")` 推成 `pair<unsigned, char *>`, 与声明处的
                // `pair<unsigned, const char *>` 成了两枚不同的类 (GCC
                // `genpreds.cc:1665`)。
                match elem.as_ref() {
                    MangleType::Qualified { cv, to } => MangleType::ptr_cv(*cv, to.clone()),
                    other => MangleType::ptr(Box::new(other.clone())),
                }
            },
            other => other,
        }
    };
    let at = &at_owned;
    match (pt, at) {
        (MangleType::Class(n), _) if names.iter().any(|x| x == n) => {
            // 形参名直接对应实参 (整棵)
            out.push((n.clone(), at.clone()));
        },
        // D317: 形参自己写着顶层 cv (`const T`) 时, cv 属于形参而不属于要推导的
        // 类型, 脱下它再按内部形状推导。
        (MangleType::Qualified { to: a, .. }, _) => collect_bindings_at(a, at, names, out, false),
        (
            MangleType::Pointer {
                to: a,
                to_cv: pat_cv,
            },
            MangleType::Pointer {
                to_cv: arg_cv,
                to: b,
            },
        ) => {
            // D(is-a) [temp.deduct.type]: 模式自己写的**所指 cv** 不进入形参绑定 ——
            // `const T *` 对 `const X *` 推 `T = X`, 对 `const volatile X *` 推
            // `T = volatile X` (参数代入后仍是 `const [volatile] X *`, 多出来的 cv 由
            // 限定转换补上)。实参缺 cv 也不影响推导 (`const T *` 对 `X *` 推 `T = X`)。
            // 旧实现直接拿裸 `to` 递归, 把实参的 const 一并丢掉 —— `U *` 对
            // `const X *` 推 `U = X`, 整个 is_a/is_a_helper 实例的形参绑不上实参;
            // 只传实参 cv 又会把模式自己的 cv 误并进 T (`const T *` 推 `const X`)。
            // 真口诀是**差集**: 内层 cv = 实参 cv − 模式 cv。
            let rest = crate::cpp::mangle::CvBits {
                is_const: arg_cv.is_const && !pat_cv.is_const,
                is_volatile: arg_cv.is_volatile && !pat_cv.is_volatile,
            };
            let inner = MangleType::qualified(rest, b.clone());
            collect_bindings_at(a, &inner, names, out, false)
        },
        // [temp.deduct.call]/1: P 是一枚**模板 id** 时，A 必须是**同一个模板**的特化，
        // 否则这一对不可推导 —— 只按「两边都是 Template、逐位 zip」会把完全无关的两枚
        // 模板当成可推导：实测 `poly<1, gw<storage> > x = pair_t<rtx_def*, machine_mode>(…)`
        // 的 `template<typename Ca> poly (const poly<N, Ca> &)` 与那枚 pair 逐位配上，
        // `Ca` 被绑成 `machine_mode`，物化出 `poly::ctor(machine_mode&)` 并当成候选交给
        // sema（`ctorinst …::ctor args=[Class("machine_mode")]`）—— 真正该中的那一枚
        // `template<typename... Cs> poly (const Cs &...)` 因此永远问不到（`D470`）。
        // 名字比较只允许可选的前导 `::`：命名空间不同的两枚模板不许并成一枚。
        (
            MangleType::Template {
                name: pn, args: pa, ..
            },
            MangleType::Template {
                name: an, args: aa, ..
            },
        ) if strip_global_qual(pn) == strip_global_qual(an) => {
            for (x, y) in pa.iter().zip(aa.iter()) {
                collect_bindings_at(x, y, names, out, false);
            }
        },
        // D1064 [temp.deduct.call]/3: 转发引用 `T&&`(T 是本函数模板形参) 遇**左值**实参
        // `U&` 时, T 必须推成 `U&` —— 这样 `T&&` 经引用折叠后仍是 `U&`, 才接得住左值。
        // 旧版落进下面「剥一层再推」那支把 T 推成裸 `U`, 注入的特化形参遂成 `U&&`,
        // 绑不上左值实参, sema 只能误挑同名非模板重载 (`pp_token_list::push_back<pp_token_event_id>
        // (*event_id)` 撞 `push_back(unique_ptr<pp_token>)` ⇒ 假拒)。只认「RvalueReference
        // 直接套着本模板形参名」这一转发引用形态; 写死的引用 / 实参本就是右值 (`U&&`) 都
        // 走原分支, 逐字不变。
        (MangleType::RvalueReference { to: a, .. }, MangleType::Reference { .. }) if matches!(a.as_ref(), MangleType::Class(n) if names.iter().any(|x| x == n)) =>
        {
            let n = match a.as_ref() {
                MangleType::Class(n) => n.clone(),
                _ => unreachable!(),
            };
            out.push((n, at.clone()));
        },
        // [temp.deduct.call]/3: 形参是**非 cv 限定**的 `T&`、实参是左值引用形态
        // (推导端用 `Reference` 编码左值, `to_cv` 就是实参对象的 cv) 时,
        // T = 实参对象的类型 **含其顶层 cv**。这里把 cv 落回 `Qualified`, 而不是
        // 让整条引用进 T —— 后者会让 T 变成 `const X&`, 依赖 T 的别名
        // (`wi::int_traits<WI_BINARY_RESULT (T1, T2)>`, `wide-int.h:2177`)
        // 当场失配 (`undeclared tpl static access`, rtl.cc 实测)。
        // 代入侧 (`substitute_type_ex` 的 Reference 臂) 会把这个 `Qualified`
        // 的 cv 并进 `to_cv`, 形参因此仍是 `const X&` (GCC `inchash.h:48` 的
        // `add_object (op_info->mode)`, `op_info` 是 `const operand_data *`)。
        // 形参自己带 cv (`const T&`) 或实参无 cv 时都不吃这一臂: 前者 cv 属于
        // 形参 (T 是去 cv 的 X), 后者与旧口径逐字相同。
        (
            MangleType::Reference { to_cv, to: a },
            MangleType::Reference {
                to_cv: arg_cv,
                to: b,
            },
        ) if !to_cv.is_const
            && !to_cv.is_volatile
            && (arg_cv.is_const || arg_cv.is_volatile)
            && matches!(a.as_ref(), MangleType::Class(n) if names.iter().any(|x| x == n)) =>
        {
            let n = match a.as_ref() {
                MangleType::Class(n) => n.clone(),
                _ => unreachable!(),
            };
            out.push((n, MangleType::qualified(*arg_cv, b.clone())));
        },
        (MangleType::Reference { to: a, .. }, MangleType::Reference { to: b, .. })
        | (MangleType::RvalueReference { to: a, .. }, MangleType::RvalueReference { to: b, .. }) => {
            collect_bindings_at(a, b, names, out, false)
        },
        (MangleType::Reference { to: a, .. }, _)
        | (MangleType::RvalueReference { to: a, .. }, _) => {
            // D317: 引用形参收**数组**实参 (字符串字面量) 时保留既有的「推成指针」
            // 口径 —— dcc 的 `std::make_pair` 是 `pair<T1,T2> make_pair (const T1&,
            // const T2&)`, `make_pair (n, "…")` 的 T2 必须是 `const char *`
            // (`gcc/genpreds.cc:1665`)。标准在这里给的是数组类型, 但这条既有口径
            // 是整个预置 `<utility>` 的形状, 不在此站改动。
            let decayed = decay_array_once(at, a);
            collect_bindings_at(a, &decayed, names, out, false)
        },
        // [temp.deduct.call]/2 + [temp.dep.constexpr]: 数组形参 `T[I]` / `T[N]`
        // 与数组实参配对 —— 元素类型继续推, 依赖边界名 `I` 从实参**长度**绑成
        // `NonType`。这是字符串字面量 (`const char[N]` 左值) 命中
        // `template<unsigned I> f (const char (&)[I])` 的唯一通道: 缺这一臂时
        // 候选按「推不出」剔除, 报 `no matching function for call to 'S2C(p_char)'`
        // (libcody 全部 TU 的首错)。
        (MangleType::Array(p, n), MangleType::Array(a, m)) => {
            if n == m {
                collect_bindings_at(p, a, names, out, false);
            }
        },
        (MangleType::Array(p, n), MangleType::ArrayDyn(a, _)) => {
            // 模式写死长度而实参长度未知: 只要长度不是 0 当作可容纳, 元素照推。
            if *n != 0 {
                collect_bindings_at(p, a, names, out, false);
            }
        },
        (MangleType::ArrayDyn(p, bound), MangleType::Array(a, m)) => {
            if let ArrayBound::Dep(name) = bound {
                if names.iter().any(|x| x.as_str() == &**name) {
                    out.push(((*name).to_string(), MangleType::NonType(*m as i64)));
                }
            }
            collect_bindings_at(p, a, names, out, false);
        },
        (MangleType::ArrayDyn(p, _), MangleType::ArrayDyn(a, _)) => {
            collect_bindings_at(p, a, names, out, false)
        },
        _ => {},
    }
}

/// 从**包形参**的 N 个实参推导出包模板形参.
///
/// `template <typename... A> void f(A... a)` 以 `(int, double)` 调用:
/// 模式 `A` 对每个实参单独推导, 同名结果按实参顺序归并成
/// `A = VariadicPack([int, double])`. 多包同模式 (`pair<A,B>...`) 同样成立:
/// 每个名字各自归并, 长度不一致时由 `pack_expand` 按 zip 规则硬报错.
fn bind_pack(
    pat: &[MangleType],
    pack_tys: &[MangleType],
    names: &[String],
    out: &mut Vec<(String, MangleType)>,
) {
    for elem in pat {
        let mut per: Vec<(String, MangleType)> = Vec::new();
        for at in pack_tys {
            collect_bindings(elem, at, names, &mut per);
        }
        let mut seen: Vec<String> = Vec::new();
        for (n, _) in &per {
            if !seen.iter().any(|s| s == n) {
                seen.push(n.clone());
            }
        }
        for n in seen {
            let tys: Vec<MangleType> = per
                .iter()
                .filter(|(bn, _)| bn == &n)
                .map(|(_, t)| t.clone())
                .collect();
            out.push((n, MangleType::VariadicPack(tys)));
        }
    }
}

// ===== D264: 「这个名字出现在哪里」的唯一走查器 =====

/// 类型 (含 `ArrayDyn` 的**依赖边界表达式**) 里出现的名字是否命中 `names`。
///
/// 存在的理由: D264 有两处要问同一个问题 —— parser 要判断「体内这个类定义是否
/// 依赖包围它的模板形参」(不依赖就照旧拉平到 TU 作用域), native 要判断「这个实例化
/// 请求的实参是否提到了体内那个块作用域类型名」。两处各写一份遍历必然漂移,
/// 于是这里是一份唯一真源。
pub fn type_mentions_name(t: &MangleType, names: &[String]) -> bool {
    if names.is_empty() {
        return false;
    }
    let hit = |n: &str| names.iter().any(|x| x == n);
    match t {
        MangleType::Class(n) => hit(n),
        MangleType::Pointer { to, .. }
        | MangleType::Reference { to, .. }
        // D311: 名字提及与引用种类无关。
        | MangleType::RvalueReference { to, .. } => {
            type_mentions_name(to, names)
        },
        MangleType::Array(t, _) => type_mentions_name(t, names),
        // 依赖既可能在元素类型上 (`U *p`), 也可能**只在边界表达式里**
        // (`char data[sizeof (U)];` —— `gcc/vec.h:1387` 就是这个形状)。
        MangleType::ArrayDyn(t, sz) => {
            type_mentions_name(t, names)
                || sz
                    .deferred()
                    .map(|d| expr_mentions_name(&d.expr, names))
                    .unwrap_or(false)
        },
        MangleType::Template { name, args } => {
            hit(name) || args.iter().any(|a| type_mentions_name(a, names))
        },
        MangleType::TplMember { name, args, tail } => {
            hit(name)
                || args.iter().any(|a| type_mentions_name(a, names))
                || tail.iter().any(|l| {
                    hit(&l.name) || l.args.iter().any(|a| type_mentions_name(a, names))
                })
        },
        MangleType::VariadicPack(p) => p.iter().any(|a| type_mentions_name(a, names)),
        MangleType::Function { ret, params } => {
            type_mentions_name(ret, names)
                || params.iter().any(|a| type_mentions_name(a, names))
        },
        MangleType::NtExpr(_, operands) => {
            operands.iter().any(|a| type_mentions_name(a, names))
        },
        // D317: 顶层 cv 不影响名字提及。
        MangleType::Qualified { to, .. } => type_mentions_name(to, names),
        _ => false,
    }
}

/// **未求值表达式** ([expr.const] 的常量表达式子式) 里出现的类型名 / 标识符。
///
/// 覆盖数组边界与 `alignas` 实参可能写出的形态: `sizeof (T)`、`sizeof (T) * N`、
/// 一元 / 括号 / 转换包装、以及裸名字 (`data[N]` 的 `N`)。
pub fn expr_mentions_name(e: &crate::cpp::parser::CppExpr, names: &[String]) -> bool {
    use crate::cpp::parser::{CppExpr, SizeofArg};
    if names.is_empty() {
        return false;
    }
    let sub = |x: &crate::cpp::parser::CppExpr| expr_mentions_name(x, names);
    let ty = |t: &MangleType| type_mentions_name(t, names);
    let word = |n: &str| names.iter().any(|m| m == n);
    match e {
        CppExpr::Ident(n) => word(n),
        CppExpr::Sizeof(SizeofArg::Pack(n)) => word(n),
        CppExpr::Sizeof(SizeofArg::Type(t)) => ty(t),
        CppExpr::Sizeof(SizeofArg::Expr(x)) => sub(x),
        // D358: `alignof` 的实参文法与 `sizeof` 同形，依赖名扫描因此同一条。
        CppExpr::Alignof(SizeofArg::Pack(n)) => word(n),
        CppExpr::Alignof(SizeofArg::Type(t)) => ty(t),
        CppExpr::Alignof(SizeofArg::Expr(x)) => sub(x),
        // 类型槽
        CppExpr::TypeidType(t) | CppExpr::Offsetof { ty: t, .. } => ty(t),
        CppExpr::Cast(t, x)
        | CppExpr::StaticCast { ty: t, expr: x }
        | CppExpr::ConstCast { ty: t, expr: x }
        | CppExpr::ReinterpretCast { ty: t, expr: x }
        | CppExpr::DynamicCast { ty: t, expr: x } => ty(t) || sub(x),
        CppExpr::VaArg { ap, ty: t } => ty(t) || sub(ap),
        // 表达式槽
        CppExpr::UnaryOp(_, x)
        | CppExpr::Ref(x)
        | CppExpr::AddrOf(x)
        | CppExpr::Noexcept(x)
        | CppExpr::Typeid(x)
        | CppExpr::PackExpansion(x)
        | CppExpr::Member(x, _)
        | CppExpr::PtrMember(x, _) => sub(x),
        CppExpr::BinOp(_, l, r) => sub(l) || sub(r),
        CppExpr::Ternary { cond, then, els } => sub(cond) || sub(then) || sub(els),
        CppExpr::Call(callee, args) => sub(callee) || args.iter().any(sub),
        CppExpr::New(_, args) | CppExpr::Comma(args) | CppExpr::OpCall { args, .. } => {
            args.iter().any(sub)
        },
        CppExpr::MultiIndex(obj, idx) => sub(obj) || idx.iter().any(sub),
        _ => false,
    }
}

// ===== AST 级替换 =====

/// 替换 `new` / `new[]` / placement-`new` 里的类型拼写。
///
/// 这三处 AST 字段 (`CppExpr::New.0`、`NewArr.ty`、`PlacementNew.ty`) 的合同是
/// **C++ 源码拼写**: sema 用 `type_name_to_cxx_type` 把它读回类型 (它认
/// `char*`、`unsigned char`、类名, 见 sema.rs 的同名函数)。此前这里在替换后
/// 落回 `type_key` —— 那是 mangle key, 只用于**身份比较**, 不是任何语法:
/// `T` 实参为 `char*` 时拼写变成 `p_char`, 于是 `unknown type name: p_char`
/// 把一条合法的 placement new 判成不支持。反过来渲染必须走
/// [`mangle_type_to_text`] (源码形态), 与字段合同同侧。
///
/// 替换本身先把整段拼写当作类型名 (`MangleType::Class`) 交给
/// [`substitute_type`]: 模板实参代入后若仍是一个名字, 原样返回即可。
/// 把 `head<a, b>` 这类**类型文本**拆成 `(head, 实参文本)`; 拆不动交回 None。
/// `new vec<T>` 的类型拼写就是这一形 (`gcc/vec.h:1775`)。
pub(crate) fn split_template_id_text(s: &str) -> Option<(&str, &str)> {
    let lt = s.find('<')?;
    let gt = s.rfind('>')?;
    if gt <= lt || !s[gt + 1..].trim().is_empty() {
        return None;
    }
    Some((s[..lt].trim(), &s[lt + 1..gt]))
}

/// 按顶层逗号切分模板实参文本 (嵌套尖括号里的逗号不算)。
pub(crate) fn split_template_arg_texts(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for (i, c) in s.char_indices() {
        match c {
            '<' => depth += 1,
            '>' => depth -= 1,
            ',' if depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            },
            _ => {},
        }
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

fn substitute_type_spelling(ty: &str, params: &[String], args: &[MangleType]) -> String {
    // `new vec<T>` 的类型文本是一枚 template-id: 整段当 `Class("vec<T>")` 交下去,
    // `T` 不是独立的形参名, 会原样留在实例体里 ⇒ `unknown type name: vec<T>`。
    // 先逐位代入, 再交回下游 `replace_template_types_in_expr` 折成实例类名。
    if let Some((head, inner)) = split_template_id_text(ty) {
        let parts: Vec<String> = split_template_arg_texts(inner)
            .iter()
            .map(|a| substitute_type_spelling(a.trim(), params, args))
            .collect();
        return format!("{}<{}>", head, parts.join(", "));
    }
    match substitute_type(&MangleType::Class(ty.to_string()), params, args) {
        MangleType::Class(n) => n,
        other => mangle_type_to_text(&other),
    }
}

/// 把类型中的模板形参替换为实参
/// D279: 「这个形参能不能由这个实参初始化」的**保守**判据 —— 只在可以确定不可行的
/// 形状上否决, 其余一律放行 (整型/枚举/浮点之间的转换、数组到指针、`0` 到指针等
/// 都留给下游既有机制, 这里没有完整 [conv] 表, 宁可不剪也不误剪)。
pub fn call_arg_compatible(param: &MangleType, arg: &MangleType) -> bool {
    fn by_ref(t: &MangleType) -> bool {
        // D311: `T&&` 也是「按引用」—— 本站的判据是保守否决, 少这一支会把
        // 「形参 `Widget&&` / 实参 `Widget` 值」这一对**误判**成可以放行。
        matches!(
            t,
            MangleType::Pointer { .. }
                | MangleType::Reference { .. }
                | MangleType::RvalueReference { .. }
        )
    }
    // 类族名: 值本身就是类/联合/枚举, 或**恰好一层**指向类族。更深一层与链式
    // 成员类型 (`TplMember`) 一律返回 None ⇒ 不参与否决。
    //
    // D374: 模板实例 (`Template`) 也是类类型 —— 它和裸类名之间没有同一性。
    // 不把 `Template(opt_mode)` 记成类族, `dyn_cast<T>(machine_mode)` 与
    // `dyn_cast<T,U>(const opt_mode<U>&)` 的同名重载就无法区分: 前者形参
    // `Class("machine_mode")` 对后者实参 `Template(opt_mode)` 被判「不可比」
    // 而放行, 于是永远选中前者, 实例体里再把 `opt_mode` 当整数用
    // (`cannot convert 'opt_mode<machine_mode>' to 'int'`)。名字比较的前提是
    // 两侧都已按别名折过 (`params_accept_call_args` 的 `fold_arg`)。
    fn record(t: &MangleType) -> Option<&str> {
        match t {
            MangleType::Class(n) => Some(n.as_str()),
            MangleType::Template { name, .. } => Some(name.as_str()),
            // D(is-a): 引用 / 指针**所指类型自己的顶层 cv** 不改变「是哪一族类」这一问。
            // `const opt_mode<U> &` 的所指是 `Qualified { const, Template (opt_mode) }`,
            // 旧实现只认裸 `Class` / `Template`, 这里交 `None` ⇒ `(None, Some(..))`
            // 落进下面「不可比放行」, 于是 `machmode.h:380` 的
            // `is_a (const opt_mode<U> &)` 抢走了 `is-a.h:243` 的 `is_a (U *p)` 的
            // 调用 `is_a <const rtx_insn *, const struct rtx_def> (p)`: 前者被实例化后
            // 体内是 `T::includes_p (…)`, T 无人代入 ⇒ `'T' not found in qualified name`
            // (print-rtl)。比名仍只比**类族名**, 不引入第二套类型等价。
            MangleType::Qualified { to, .. } => record(to),
            // D(is-a-ref): **引用不改变「是哪一族类」** —— `operand *&` 与 `operand *`
            // 在这一问上同族 (被指对象都没变)。旧实现把引用与指针合在同一层只剥
            // 一次, 于是 `Reference{Pointer{operand}}` (vec 的 `T& operator[]` 对
            // `T = operand *` 的返回值) 剥完仍是 `Pointer`, 落进 `_ => None` ⇒
            // `(Some(..), None)` 整条放行, `is_a <capture *> (e->ops[0])` 选中
            // machmode 的 `is_a (machine_mode)`, 实例体里 `T::includes_p` 的 T 是
            // `capture *` ⇒ `'T' not found in qualified name` (genmatch)。
            // 引用层可以逐跳剥尽, 指针仍只认**一层** (`record` 的定义见上)。
            MangleType::Reference { to, .. } | MangleType::RvalueReference { to, .. } => record(to),
            MangleType::Pointer { to, .. } => match &**to {
                MangleType::Class(n) => Some(n.as_str()),
                // D374 已把 `Template` 记成类族 (它和裸类名没有同一性), 这里同样要认
                // —— `const opt_mode<U> &` 的所指是**裸** `Template(opt_mode)`
                // (`const` 落在引用的 `to_cv` 上, 不是 `Qualified` 包装), 只认 `Class`
                // 会让 `record` 交 None, 重载可行性这一闸就放行了它 (见上一条注释)。
                MangleType::Template { name, .. } => Some(name.as_str()),
                MangleType::Qualified { to: inner, .. } => match &**inner {
                    MangleType::Class(n) => Some(n.as_str()),
                    MangleType::Template { name, .. } => Some(name.as_str()),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        }
    }
    if type_key(param) == type_key(arg) {
        return true;
    }
    // [conv.qual]/4 + [over.match.viable]/1: 指针转换**不许剥掉**所指的 cv ——
    // `const T *` 交进 `T *` 没有隐式转换。下面那闸（以及 `record`）只比类族名，
    // 忽略 pointee 的 cv，于是「仅差所指 cv」的同名模板重载在**显式模板实参**的
    // 调用点会被判成同族可行、按登记顺序选中非 const 那一支；随后 `coerce_to`
    // 才硬拒，报出源与目标逐字相同的 `invalid conversion`（GCC `gimple.h:98/104`
    // 的 `GIMPLE_CHECK2 (gimple *)` / `GIMPLE_CHECK2 (const gimple *)`，两只 TU
    // c-gimplify.cc / c-pretty-print.cc 的首错）。判据用既定真源 `CvBits::covers`：
    // 加 cv 可以、剥 cv 不行，只否决确定不可行的一形。
    if let (MangleType::Pointer { to_cv: pcv, .. }, MangleType::Pointer { to_cv: acv, .. }) =
        (param, arg)
    {
        if !pcv.covers(*acv) {
            return false;
        }
    }
    // 非 const 左值/右值引用不能接收 const 实参；反向绑定合法。
    if let (
        MangleType::Reference { to_cv: pcv, .. } | MangleType::RvalueReference { to_cv: pcv, .. },
        MangleType::Reference { to_cv: acv, .. } | MangleType::RvalueReference { to_cv: acv, .. },
    ) = (param, arg)
    {
        if !pcv.covers(*acv) {
            return false;
        }
    }
    // D621 [conv.ptr]/1 + [over.match.viable]/1 的**标量那一侧**: 形参是标量而实参是指针 /
    // 数组 / `nullptr` ⇒ 这一格**确定不可行** —— 指针到整型 / 浮点 / `bool` 没有任何标准转换
    // (`bool` 那一条只在「语境转换」里成立, 函数实参不是那个语境)。
    //
    // 修前这条不在否决集里, 于是同名重载 `g (T)` / `g (T *)` 配上**显式**模板实参
    // `g<int> (p)` 时永远选中第一枚 (形参折成 `int`), 调用点随后硬错
    // `cannot convert 'int *' to 'int' in call argument` (g++ `1 2`; 自由函数那一族
    // `g<int> (p)` 逐字同红 ⇒ 缺口在这条口径本身, 不在成员调用那一路)。
    //
    // 反方向 (形参指针 / 实参整型) **不否决**: 那是空指针常量 `0` / `NULL` 的合法通道
    // ([conv.ptr]/4), 而这一问手上只有类型、看不见「是不是常量表达式零」—— 按 `D279` 的
    // 同一保守口径, 宁可不剪也不误剪。
    if scalar_param_rejects_pointer_arg(param, arg) {
        return false;
    }
    /// D(is-a) 同族模板实例的**实参视图**: 剥掉一层引用/指针与顶层 cv 后取
    /// `(模板名, 实参表)`。`debug_helper (vec<T> &)` 与
    /// `debug_helper (vec<T, va_gc> &)` 是**两枚不同的类**, 只比模板名会让前者
    /// 永远先中 —— 调用点随即把 `vec<T, va_gc, vl_embed>` 绑到
    /// `vec<T, va_heap, vl_ptr> &` 上 (`cannot bind non-const lvalue reference`,
    /// GCC `print-rtl.cc` 的 `DEFINE_DEBUG_VEC`)。
    fn tpl_view(t: &MangleType) -> Option<(&str, &[MangleType])> {
        fn peel(t: &MangleType) -> &MangleType {
            match t {
                MangleType::Qualified { to, .. } => peel(to),
                other => other,
            }
        }
        let t = peel(t);
        let t = match t {
            MangleType::Pointer { to, .. }
            | MangleType::Reference { to, .. }
            | MangleType::RvalueReference { to, .. } => peel(to),
            other => other,
        };
        match t {
            MangleType::Template { name, args } => Some((name.as_str(), args.as_slice())),
            _ => None,
        }
    }
    match (record(param), record(arg)) {
        (Some(p), Some(a)) => {
            // 同族模板实例: 模板实参也必须逐位相容。段数不一致 (调用方可能还没补齐
            // 默认实参) 时保守不剪, 维持旧口径 —— 只否决「段数相同且确有实参不同」。
            if let (Some((pn, pa)), Some((an, aa))) = (tpl_view(param), tpl_view(arg)) {
                if pn == an
                    && pa.len() == aa.len()
                    && !pa
                        .iter()
                        .zip(aa.iter())
                        .all(|(x, y)| call_arg_compatible(x, y))
                {
                    return false;
                }
            }
            // 值与指针/引用之间没有隐式转换 (0/NULL 那一类实参推出来是标量, 走不到这里)。
            // 例外只有「引用形参 ← 同族的**值**实参」: 那可能是合法的 const 引用绑定
            // ([dcl.init.ref]/5.3), 而这一问手上看不见 cv 与值类别 ⇒ 同族不否决,
            // 交 sema 的绑定检查 (D279 的保守口径)。其余 by_ref 不一致仍确定不可行。
            if by_ref(param) != by_ref(arg) {
                let ref_to_value = (matches!(
                    param,
                    MangleType::Reference { .. } | MangleType::RvalueReference { .. }
                ) && !by_ref(arg))
                    || (matches!(
                        arg,
                        MangleType::Reference { .. } | MangleType::RvalueReference { .. }
                    ) && !by_ref(param));
                if !ref_to_value {
                    return false;
                }
            }
            p == a
        },
        _ => true,
    }
}

/// D621: 「形参这一格是不是标量、实参这一格是不是指针」那一问的**唯一**答案。
///
/// 两侧都先脱掉**顶层** `Qualified` (cv 不参与这一问); 形参是**引用**时整问不作答 ——
/// 引用绑定是另一条轴 (`T *&` 收 `T *` 是合法绑定, 折成标量会把那一格误否决)。
fn scalar_param_rejects_pointer_arg(param: &MangleType, arg: &MangleType) -> bool {
    fn unq(t: &MangleType) -> &MangleType {
        match t {
            MangleType::Qualified { to, .. } => unq(to),
            other => other,
        }
    }
    let p = unq(param);
    if matches!(p, MangleType::Reference { .. } | MangleType::RvalueReference { .. }) {
        return false;
    }
    let param_scalar = matches!(
        p,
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
            | MangleType::Int128
            | MangleType::UInt128
            | MangleType::Wchar
            | MangleType::Char16
            | MangleType::Char32
            | MangleType::Float
            | MangleType::Double
            | MangleType::LongDouble
            | MangleType::Complex(_)
    );
    // 枚 / 类**不**在 param_scalar 里: `machine_mode` 这类「按整型实现的枚举」在类型层是
    // 类族名, 把它当标量就会把 `is_a (machine_mode)` 那一族 D279 的既有否决形状改掉。
    let arg_pointer_like = matches!(
        unq(arg),
        MangleType::Pointer { .. }
            | MangleType::Array(..)
            | MangleType::ArrayDyn(..)
            | MangleType::NullPtr
    );
    param_scalar && arg_pointer_like
}

pub fn substitute_type(ty: &MangleType, params: &[String], args: &[MangleType]) -> MangleType {
    substitute_type_ex(ty, params, args, false)
}

/// D440 [temp.arg.template]: 名位上的模板模板形参代入 —— `name` 是形参且绑定到
/// 类名 / 模板名时返回那个名字, 否则 `None` (原样保留)。
///
/// 绑定值的两种编码: 裸模板名按 `Class(名)` 存 (parser 的
/// `typename Allocator = xcallocator`), 特化形态按 `Template{名, 实参}` 存。
///
/// **绝不代入实例类名**: dcc 把「注入类名」(injected-class-name, [class.names]/1)
/// 也记成一枚形参 (`template<> struct generic_wide_int<storage>` 的表是
/// `["storage","generic_wide_int"]`, 实测 `params=["N","C","poly_int"]`), 其绑定值就是
/// 当前实例 `Class(__dcc_template_poly_int_n1_ushort)`。而 C++ 里 template-id 的**头段**
/// 只能是一个模板名 ([temp.names]/1), 一个已经单态化出来的类根本不能当模板模板实参。
/// 因此绑定值是实例名时, 这个「形参」其实是以**类型**身份被使用的注入类名 —— 代入只会
/// 把 `vec<T, A, vl_embed>::pop_ret_type` 这种链的头段换成实例名、却把 template-id 的
/// 实参表留在原地, 得到一条注册表里谁也解释不了的链 (`cannot resolve qualified type-id`)。
fn subst_template_head(name: &str, params: &[String], args: &[MangleType]) -> Option<String> {
    let idx = params.iter().position(|p| p == name)?;
    let bn = match args.get(idx)? {
        MangleType::Class(bn) if !is_instance_class_name(bn) => bn.clone(),
        MangleType::Template { name: bn, .. } => bn.clone(),
        _ => return None,
    };
    Some(bn)
}

/// `in_pattern` = 当前正处在一个**展开模式** (`VariadicPack` 的 payload)
/// 内部. 该语境下引用**包形参**的名字必须原样保留 —— 它是 [`pack_expand`]
/// 后面要 zip 的那个包; 若在这里就换成整条实参表, 模式会失去包身份
/// (`A... args` 变成 `{int,double}... args`), 摊平就无从下手.
/// 绑定到**非包**实参的形参在两种语境下都照常替换.
fn substitute_type_ex(
    ty: &MangleType,
    params: &[String],
    args: &[MangleType],
    in_pattern: bool,
) -> MangleType {
    let sub = |t: &MangleType| substitute_type_ex(t, params, args, in_pattern);
    let _ = &sub;
    match ty {
        MangleType::Class(n) => {
            if let Some(idx) = params.iter().position(|p| p == n) {
                if let Some(a) = args.get(idx) {
                    if in_pattern && matches!(a, MangleType::VariadicPack(_)) {
                        return ty.clone();
                    }
                    return a.clone();
                }
            }
            // D114: 限定名 `Descriptor::value_type` 的**首段**是模板形参时同样必须代入。
            // 原实现只把整串名字与形参比对 (`n == "Descriptor::value_type"` 永远命不中),
            // 使这类间接依赖名在实例化后依旧顶着形参名: GCC `hash-table.h:376` 的
            // `typedef typename Descriptor::value_type value_type;` 实例化后仍是
            // `Class("Descriptor::value_type")`, 下游无人能解析 (也阻住了成员别名链
            // 把 `value_type` 折到具体类型)。只对**类目标**代入: 形参绑到另一个类
            // `C` 时得到 `C::rest`, 绑到类模板实参 `X<Args>` 时得到已有的
            // `TplMember{X, Args, rest}` (由 `lower` 查 `inst_typedefs` 展开);
            // 形参绑到非类 (如 `int`) 时 `int::rest` 本就不是合法 C++, 原样保留。
            if let Some(pos) = n.find("::") {
                let (head, rest) = (&n[..pos], &n[pos + 2..]);
                if let Some(idx) = params.iter().position(|p| p == head) {
                    // T 绑定带顶层 cv 时 (`T = const X`), 限定名首段的属主查找与
                    // `X::rest` 相同 —— cv 在属主位没有意义。不剥掉这一层就会把
                    // `T::includes_p` 原样留给 sema (`'T' not found in qualified
                    // name`, print-rtl 的 `is_a<const rtx_insn *>` 实例族)。
                    let bound = args.get(idx).map(|a| match a {
                        MangleType::Qualified { to, .. } => to.as_ref(),
                        other => other,
                    });
                    match bound {
                        Some(MangleType::Class(m)) => {
                            // 去掉 elaborated 前缀再拼接: `struct Outer::Inner` 代入后
                            // 不应留下 `struct Foo::Inner` 这种半缀形态。
                            let mb = crate::cpp::sema::elaborated_tag_name(m).unwrap_or(m);
                            return MangleType::Class(format!("{mb}::{rest}"));
                        },
                        Some(MangleType::Template { name, args: tas }) => {
                            // D212: `rest` 本身可以是**多段**限定名 (`init_cast<Cs>::type`
                            // 在模板体里被 parser 存成整串 `Class("C::init_cast::type")`
                            // 的形态), 所以这里按 `::` 拆成**链尾的全部链接**, 而不是一次
                            // 只挂一段 —— 少一段就是 D212 之前的墙。
                            let tail: Vec<TplSegment> = rest
                                .split("::")
                                .filter(|s| !s.is_empty())
                                .map(|s| TplSegment::new(s.to_string()))
                                .collect();
                            if tail.is_empty() {
                                return ty.clone();
                            }
                            return MangleType::tpl_chain(name.clone(), tas.clone(), tail);
                        },
                        _ => {},
                    }
                }
            }
            ty.clone()
        },
        // 包类型本身 recurse 到元素 (之前由下面的 `other => clone()`
        // 直接原样返回, 导致 `A...` 里的 `A` 永远替换不掉), 并进入模式语境.
        MangleType::VariadicPack(packed) => MangleType::VariadicPack(
            packed
                .iter()
                .map(|t| substitute_type_ex(t, params, args, true))
                .collect(),
        ),
        // D87: 替换保持类型身份 —— 所指 cv 跟着一起代入。
        MangleType::Pointer { to_cv, to: t } => {
            let inner = sub(t);
            // D(vec) [temp.deduct.type]: 代入的 T 带**顶层 cv** 时
            // (偏特化 `traits<T*>` 对 `const void*` 推得 `T = const void`,
            //  body 里写 `typedef T *value_type;`), 该 cv 属于**所指类型**,
            // 必须折进 `to_cv`: 留成 `Pointer{NONE, Qualified{const,Void}}`
            // 一是 `type_key` 变 `p_q_c_void` 与规范形态 `p_c_void` 分裂实例键,
            // 二是 `convert_type` 的 `Qualified` 臂会直接丢掉这一位 ⇒ `void*`。
            // 归一到 `Pointer{const, Void}` 才与声明处同一身份。
            let (base, inner_cv) = inner.peel_top_cv();
            MangleType::ptr_cv(to_cv.union_with(inner_cv), Box::new(base.clone()))
        },
        // D(vec): 引用两臂与上面 Pointer 同律 —— 代入的 T 若带顶层 cv, 折进 to_cv
        // 而不留成 `Reference{NONE, Qualified{…}}` (否则引用所指 cv 同样丢失)。
        MangleType::Reference { to_cv, to: t } => {
            let inner = sub(t);
            let (base, inner_cv) = inner.peel_top_cv();
            MangleType::lref_cv(to_cv.union_with(inner_cv), Box::new(base.clone()))
        },
        // D311: 代入保持引用类别; 实参自身是引用时由 [`MangleType::rref_cv`] 的构造
        // 入口按 [dcl.ref]/9 坍缩 —— `T = int&` 的 `T&&` 得 `int&`, 不是 `int& &&`
        // (转发规则里那一句「单参数 T&& 优先推成 lvalue reference」在类型层的落点)。
        MangleType::RvalueReference { to_cv, to: t } => {
            let inner = sub(t);
            let (base, inner_cv) = inner.peel_top_cv();
            MangleType::rref_cv(to_cv.union_with(inner_cv), Box::new(base.clone()))
        },
        MangleType::Array(t, n) => MangleType::Array(Box::new(sub(t)), *n),
        // [temp.dep.constexpr]: 依赖边界数组 `T items[N]` 实例化时代入。
        // 形参名命中一个已折成 `NonType(v)` 的实参 -> 数组折回定长 `Array`;
        // 否则 (未实例化的模板定义体 / 实参仍为符号) 保留 `ArrayDyn`。
        // [dcl.array]/5 的 `Deferred` 边界 (parser 折不动的**显式**边界, 例如
        // `int a[traits<X>::s]`) 不是依赖边界 —— 它没有形参名可代入, 原样带着
        // 表达式走, 由 `Sema::convert_type` 求值 (求不出 = 硬诊断), 因此这里
        // 绝不参与 `NonType` 代入, 以免把两个不同语义的边界混进同一张名字表。
        MangleType::ArrayDyn(t, sz) => {
            let elem = sub(t);
            if let Some(name) = sz.dep_name() {
                if let Some(idx) = params
                    .iter()
                    .position(|p| p == name || short_name(p) == short_name(name))
                {
                    if let Some(MangleType::NonType(v)) = args.get(idx) {
                        return MangleType::Array(Box::new(elem), (*v).max(0) as usize);
                    }
                }
            }
            // D309 [dcl.array]/5 + [temp.dep.constexpr]: `Deferred` 边界的**表达式**里
            // 同样可能写着模板形参 —— `gcc/vec.h:1387` 的 `char data[sizeof (T)];`
            // 就是这一形。旧规则「Deferred 没有形参名可代入」只对**判别式**成立
            // (不许把显式边界折成 `NonType` 定长, 那条上面已保住), 不对表达式内部的
            // 类型代入成立: 折不动是 parser 单趟扫描的限制, 而代入实参正是让 sema
            // 唯一的折叠入口 `fold_int_const` 有值可折的唯一出路 —— 否则每个实例都
            // 带着 `sizeof (T)` 去排版, 报 `array bound 'sizeof (T)' is not an integer
            // constant expression` (实测 13 只 generator TU 榜首的下一环)。
            // `text` 保持**源码原文**: 该字段的定义就是「parser 从 `[` 与 `]` 之间精确
            // 切出的原文」, 诊断与类型键引用它; 求值一律走 `expr`。
            let bound = match sz {
                ArrayBound::Deferred(b) => {
                    ArrayBound::Deferred(std::rc::Rc::new(DeferredArrayBound {
                        text: b.text.clone(),
                        expr: substitute_expr(&b.expr, params, args),
                    }))
                },
                other => other.clone(),
            };
            MangleType::ArrayDyn(Box::new(elem), bound)
        },
        MangleType::Template { name, args: targs } => {
            let new_args: Vec<MangleType> = targs.iter().map(sub).collect();
            // D440 [temp.arg.template]: 模板模板形参作 template-id 的**头段**时,
            // 头段名同样要代入 —— 旧实现只换实参不换名, 实例体里留下
            // `Template{name:"A", args:[int]}`, 下游 `instantiated_class_name` 拼出
            // 从未定义过的 `__dcc_template_A_int` (sema 只能报
            // `unknown class type`)。实测两形: GCC `hash-table.h:845` 的
            // `Allocator<value_type>::data_free` 与最小形
            // `template<typename T, template<typename> class A = alloc> struct H
            // { A<T> *p; }`。C++ 里类型形参名后面跟 `<…>` 必是模板模板形参
            // ([temp.names]/1), 因此这条替换不会误改合法源码。
            if let Some(bn) = subst_template_head(name, params, args) {
                return MangleType::Template {
                    name: bn,
                    args: new_args,
                };
            }
            MangleType::Template {
                name: name.clone(),
                args: new_args,
            }
        },
        // `Tpl<Args>::member` 的实参递归替换; name/member 保留
        // (typedef 展开由 lower 在查 inst_typedefs 时完成)
        // D212: 链上**每一段**的实参表都代入, 段名保留 (与头段同一口径)。
        // 只折头段而漏掉中间段, 就等于把第 3 段以后的依赖形参洗成非依赖 ——
        // 静默错值。
        MangleType::TplMember {
            name,
            args: targs,
            tail,
        } => {
            // D440: 头段也可能是模板模板形参 (`A<T>::type`), 与 `Template` 臂同判据。
            let head = subst_template_head(name, params, args).unwrap_or_else(|| name.clone());
            MangleType::TplMember {
                name: head,
                args: targs.iter().map(sub).collect(),
                tail: tail
                    .iter()
                    .map(|l| {
                        TplSegment::with_args(l.name.clone(), l.args.iter().map(sub).collect())
                    })
                    .collect(),
            }
        },
        // [temp.dep.constexpr]: 依赖非类型子式的**操作数**里同样带着形参名
        // (`!is_pointer<T>::value` 的 `T`), 不代入就永远折不出值。
        MangleType::NtExpr(op, operands) => {
            MangleType::NtExpr(*op, operands.iter().map(sub).collect())
        },
        // D105: 函数类型的 ret 与 params 都递归代入（与 Array/Pointer 同样保持元素类型身份），
        // 使模板内 `typedef Ret Name(T);` 实例化后形参里的依赖 T 也能替换。
        MangleType::Function { ret, params: fp } => MangleType::Function {
            ret: Box::new(sub(ret)),
            params: fp.iter().map(sub).collect(),
        },
        // D317: 顶层 cv 是类型身份的一部分 ([basic.type.qualifier]/1), 代入时保留。
        MangleType::Qualified { cv, to: t } => MangleType::qualified(*cv, Box::new(sub(t))),
        other => other.clone(),
    }
}

/// Re-parse substituted declaration text and perform semantic analysis for dependent names
/// This implements the Route A approach: keep text substitution but add semantic pass on top
pub fn substitute_and_resolve(
    decl: &CppDecl,
    params: &[String],
    args: &[MangleType],
    class_rename: Option<&str>,
) -> Result<CppDecl, String> {
    // Step 1: Text substitution (existing behavior)
    let substituted = substitute_decl(decl, params, args, class_rename);

    // TODO: Future enhancement - re-parse and run semantic analysis:
    // 2. Serialize substituted AST back to text
    // 3. Re-parse into fresh AST
    // 4. Run semantic analysis with instantiation context
    // 5. Resolve dependent names using actual template arguments
    // For now, maintain backward compatibility by returning text-substituted result
    Ok(substituted)
}

/// 递归替换表达式内出现的模板形参类型
pub fn substitute_expr(e: &CppExpr, params: &[String], args: &[MangleType]) -> CppExpr {
    match e {
        CppExpr::Cast(ty, inner) => CppExpr::Cast(
            substitute_type(ty, params, args),
            Box::new(substitute_expr(inner, params, args)),
        ),
        // `T()` 值初始化: 只有目标类型可能提到模板形参。
        CppExpr::ValueInit(ty) => CppExpr::ValueInit(substitute_type(ty, params, args)),
        CppExpr::StaticCast { ty, expr } => CppExpr::StaticCast {
            ty: substitute_type(ty, params, args),
            expr: Box::new(substitute_expr(expr, params, args)),
        },
        CppExpr::ConstCast { ty, expr } => CppExpr::ConstCast {
            ty: substitute_type(ty, params, args),
            expr: Box::new(substitute_expr(expr, params, args)),
        },
        CppExpr::ReinterpretCast { ty, expr } => CppExpr::ReinterpretCast {
            ty: substitute_type(ty, params, args),
            expr: Box::new(substitute_expr(expr, params, args)),
        },
        CppExpr::DynamicCast { ty, expr } => CppExpr::DynamicCast {
            ty: substitute_type(ty, params, args),
            expr: Box::new(substitute_expr(expr, params, args)),
        },
        CppExpr::TypeidType(ty) => CppExpr::TypeidType(substitute_type(ty, params, args)),
        CppExpr::Sizeof(SizeofArg::Type(ty)) => {
            CppExpr::Sizeof(SizeofArg::Type(substitute_type(ty, params, args)))
        },
        CppExpr::Sizeof(SizeofArg::Expr(x)) => {
            CppExpr::Sizeof(SizeofArg::Expr(Box::new(substitute_expr(x, params, args))))
        },
        // D358: 单态化必须把 `alignof(T)` 里的 `T` 也代入 —— 漏这一臂时模板体里的
        // `alignof (vec_stdlayout)` 会留着**未代入的形参名**去问布局，折不出常量，
        // 于是 `static_assert` 空转（本站那条墙的真值面）。
        CppExpr::Alignof(SizeofArg::Type(ty)) => {
            CppExpr::Alignof(SizeofArg::Type(substitute_type(ty, params, args)))
        },
        CppExpr::Alignof(SizeofArg::Expr(x)) => {
            CppExpr::Alignof(SizeofArg::Expr(Box::new(substitute_expr(x, params, args))))
        },
        CppExpr::TypedInitList { ty, elems } => CppExpr::TypedInitList {
            ty: substitute_type(ty, params, args),
            elems: elems
                .iter()
                .map(|x| substitute_expr(x, params, args))
                .collect(),
        },
        CppExpr::Member(o, s) => {
            CppExpr::Member(Box::new(substitute_expr(o, params, args)), s.clone())
        },
        // [temp.dep.type]: 表达式语境里的模板 id 也要把形参名换成实参。以前这两个
        // 形态没有分支, `is_pointer<T>::value` 在 `ptr_rank<int>` 与 `ptr_rank<int*>`
        // 里保持同一份未替换的实参, 于是两个实例读到同一个常量。
        CppExpr::TplStaticAccess {
            name,
            args: targs,
            tail,
            member,
        } => CppExpr::TplStaticAccess {
            // D440: 头段也可能是模板模板形参 (`A<T>::data_free`), 与
            // [`substitute_type_ex`] 的 `Template` 臂同一判据。
            name: subst_template_head(name, params, args).unwrap_or_else(|| name.clone()),
            args: targs
                .iter()
                .map(|a| substitute_type(a, params, args))
                .collect(),
            // D616: 链尾的实参表同样可能含形参 (`A<T>::Box<N>::got`), 与头段
            // 同一代入口径 —— 漏这段会让两个实例共用一条**未代入**的链。
            tail: tail
                .iter()
                .map(|l| {
                    TplSegment::with_args(
                        l.name.clone(),
                        l.args
                            .iter()
                            .map(|a| substitute_type(a, params, args))
                            .collect(),
                    )
                })
                .collect(),
            member: member.clone(),
        },
        CppExpr::TemplateIdent { name, args: targs } => CppExpr::TemplateIdent {
            name: subst_template_head(name, params, args).unwrap_or_else(|| name.clone()),
            args: targs
                .iter()
                .map(|a| substitute_type(a, params, args))
                .collect(),
        },
        CppExpr::PtrMember(o, s) => {
            CppExpr::PtrMember(Box::new(substitute_expr(o, params, args)), s.clone())
        },
        // D618: 成员模板的**显式**实参表同样随实例体代换 (`s.template f<U> (x)`
        // 在实例体里必须变成 `f<int>`), 否则请求点拿到的是模板形参名、折不开。
        CppExpr::MemberTemplate {
            obj,
            name,
            args: targs,
            is_arrow,
        } => CppExpr::MemberTemplate {
            obj: Box::new(substitute_expr(obj, params, args)),
            name: name.clone(),
            args: targs
                .iter()
                .map(|a| substitute_type(a, params, args))
                .collect(),
            is_arrow: *is_arrow,
        },
        CppExpr::MemberStar(o, s) => {
            CppExpr::MemberStar(Box::new(substitute_expr(o, params, args)), s.clone())
        },
        CppExpr::PtrMemberStar(o, s) => {
            CppExpr::PtrMemberStar(Box::new(substitute_expr(o, params, args)), s.clone())
        },
        CppExpr::Call(f, as_) => {
            // 模板参数名在表达式语境中作为类型使用时 (如 `T()`、`new T`),
            // 替换为实际类型名或零值初始化.
            if let CppExpr::Ident(name) = f.as_ref() {
                if let Some(idx) = params.iter().position(|p| p == name) {
                    if let Some(a) = args.get(idx) {
                        match a {
                            MangleType::Class(n) => {
                                return CppExpr::Call(
                                    Box::new(CppExpr::Ident(n.clone())),
                                    as_.iter()
                                        .map(|x| substitute_expr(x, params, args))
                                        .collect(),
                                );
                            },
                            // 类模板实例绑定 (`typedef coord<canvas> coord_t` 经
                            // `member_typedef_bindings` 折出的 `Template`)也是**类**:
                            // `coord_t (x, y)` 是临时量构造, 不是标量 functional cast。
                            // 必须把实参**整个**带走 —— 落进下面标量那一格会发
                            // `Cast(coord<canvas>, x)`、把 `y` 丢掉, sema 只剩一枚
                            // int 实参去问 `coord` 的构造, 选中拷贝构造后报
                            // `invalid initialization of reference of type 'const
                            // coord<canvas>&' from expression of type 'int'`
                            // (实测 GCC text-art/canvas.cc 的首错)。写成 TemplateIdent
                            // 交回同一座类模板构造出口 (与直接写 `coord<canvas>(x,y)`
                            // 同一形态), 保住全部实参。
                            MangleType::Template { name: tn, args: ta } => {
                                return CppExpr::Call(
                                    Box::new(CppExpr::TemplateIdent {
                                        name: tn.clone(),
                                        args: ta.clone(),
                                    }),
                                    as_.iter()
                                        .map(|x| substitute_expr(x, params, args))
                                        .collect(),
                                );
                            },
                            // 非类类型的函数式类型转换: `T()` 值初始化为 0;
                            // `T(x)` 是 functional cast, 必须保留实参值 (Cast 到 T),
                            // 不能把实参丢弃成 0。
                            _ => {
                                return match as_.as_slice() {
                                    [] => CppExpr::IntLit(0),
                                    _ => CppExpr::Cast(
                                        a.clone(),
                                        Box::new(substitute_expr(&as_[0], params, args)),
                                    ),
                                };
                            },
                        }
                    }
                }
            }
            CppExpr::Call(
                Box::new(substitute_expr(f, params, args)),
                as_.iter()
                    .map(|a| substitute_expr(a, params, args))
                    .collect(),
            )
        },
        CppExpr::New(ty, as_) => CppExpr::New(
            substitute_type_spelling(ty, params, args),
            as_.iter()
                .map(|a| substitute_expr(a, params, args))
                .collect(),
        ),
        CppExpr::NewArr { ty, count, init } => CppExpr::NewArr {
            ty: substitute_type_spelling(ty, params, args),
            count: Box::new(substitute_expr(count, params, args)),
            init: init
                .iter()
                .map(|e| substitute_expr(e, params, args))
                .collect(),
        },
        CppExpr::PlacementNew { ptr, ty, args: as_ } => CppExpr::PlacementNew {
            ptr: Box::new(substitute_expr(ptr, params, args)),
            ty: substitute_type_spelling(ty, params, args),
            args: as_
                .iter()
                .map(|a| substitute_expr(a, params, args))
                .collect(),
        },
        CppExpr::BinOp(op, l, r) => CppExpr::BinOp(
            *op,
            Box::new(substitute_expr(l, params, args)),
            Box::new(substitute_expr(r, params, args)),
        ),
        CppExpr::UnaryOp(op, x) => {
            CppExpr::UnaryOp(*op, Box::new(substitute_expr(x, params, args)))
        },
        CppExpr::Ref(x) => CppExpr::Ref(Box::new(substitute_expr(x, params, args))),
        CppExpr::AddrOf(x) => CppExpr::AddrOf(Box::new(substitute_expr(x, params, args))),
        CppExpr::Delete(x) => CppExpr::Delete(Box::new(substitute_expr(x, params, args))),
        // D257: 伪析构调用 `dst->~T ()` —— `~` 后那个类型在模板体里就是**形参名**,
        // 必须与对象操作数一起代入 (`gcc/vec.h:209` 的 `vec_destruct`)。
        CppExpr::PseudoDtor { obj, ty, is_arrow } => CppExpr::PseudoDtor {
            obj: Box::new(substitute_expr(obj, params, args)),
            ty: substitute_type(ty, params, args),
            is_arrow: *is_arrow,
        },
        CppExpr::DeleteArr(x) => CppExpr::DeleteArr(Box::new(substitute_expr(x, params, args))),
        CppExpr::Noexcept(x) => CppExpr::Noexcept(Box::new(substitute_expr(x, params, args))),
        CppExpr::Typeid(x) => CppExpr::Typeid(Box::new(substitute_expr(x, params, args))),
        CppExpr::MultiIndex(o, idx) => CppExpr::MultiIndex(
            Box::new(substitute_expr(o, params, args)),
            idx.iter()
                .map(|x| substitute_expr(x, params, args))
                .collect(),
        ),
        CppExpr::Ternary { cond, then, els } => CppExpr::Ternary {
            cond: Box::new(substitute_expr(cond, params, args)),
            then: Box::new(substitute_expr(then, params, args)),
            els: Box::new(substitute_expr(els, params, args)),
        },
        CppExpr::Comma(xs) => CppExpr::Comma(
            xs.iter()
                .map(|x| substitute_expr(x, params, args))
                .collect(),
        ),
        CppExpr::InitList(xs) => CppExpr::InitList(
            xs.iter()
                .map(|x| substitute_expr(x, params, args))
                .collect(),
        ),
        CppExpr::OpCall { op, args: as_ } => CppExpr::OpCall {
            op: op.clone(),
            args: as_
                .iter()
                .map(|a| substitute_expr(a, params, args))
                .collect(),
        },
        CppExpr::Lambda(lam) => CppExpr::Lambda(crate::cpp::parser::LambdaExpr {
            captures: lam.captures.clone(),
            params: lam
                .params
                .iter()
                .map(|(n, t)| (n.clone(), substitute_type(t, params, args)))
                .collect(),
            body: substitute_body(&lam.body, params, args),
            closure_name: lam.closure_name.clone(),
            is_mutable: lam.is_mutable,
            ret: lam.ret.as_ref().map(|t| substitute_type(t, params, args)),
        }),
        // D219: 限定名 `T::m` 里**与模板形参同名的段**必须一起代入。单态化后留下裸
        // `T` 的话, sema 的 QualifiedAccess 解析在第一段就报
        // `'T' not found in qualified name` —— 实测触发源是 GCC `machmode.h:375`
        // ```cpp
        // template<typename T> inline bool is_a (machine_mode m) { return T::includes_p (m); }
        // ```
        // 它是 D216 + D217 连清两层之后 25/34 generator TU 的新首错。
        // 代入规则与下面 [`CppExpr::Ident`] 臂**同源** (类型形参 → 实参类名);
        // 逐段判断而不是只判首段: 命名空间段与形参同名即代入, 不同名原样保留,
        // 因此既有 `std::x` / `ns::Cls::y` 的替换结果逐字不变。
        //
        // D299: 形参绑到的实参是 **template-id** (`template<K, typename Traits =
        // default_hash_traits<K>> class hash_set` 的 `Traits::hash (k)`, 真源
        // `gcc/hash-set.h:35-39,58`) 时, 那不是一个可以塞进限定名段里的**名字** ——
        // 目标是 `default_hash_traits<K>::hash`, 只能换成源语法同一形态的节点
        // [`CppExpr::TplStaticAccess`] (parser 写 `Tpl<Args>::m` 时产的就是它, D270
        // 已教会 sema 沿这枚节点解析静态成员函数)。留在段里 = 裸形参名 = 同一个
        // 硬错; 换成实例名则要在代入点重算实例身份, 而实例身份只能在
        // [`TemplateRegistry`] 那条唯一归一路径上算 (D170), 本函数没有 reg。
        // 因此这里只做**保结构的改写**, 不猜名字。
        // D302: 类型谓词的实参是**类型**, 依赖形参 (`__has_trivial_destructor (T)`) 必须
        // 跟着代入 —— 留在 `T` 上就没人能把它折回真类型 (D256/D260 的同一课)。
        CppExpr::TypeTrait { k, ty } => CppExpr::TypeTrait {
            k: *k,
            ty: substitute_type(ty, params, args),
        },
        CppExpr::QualifiedAccess(path, name) => {
            // D616: 限定链的**头段**是绑定到 template-id 的形参时, 整条链
            // (`Traits::Inner::hash` / `Traits::Box<…>::got`) 都要保结构下发 ——
            // 旧模型只建模「头段 + 一枚末段」, 于是多段链原样留下裸形参名。
            // 现在尾段全落在 `tail` 里, 与 parser 产出的同形节点走同一条解析真源
            // ([`TemplateRegistry::resolve_type_chain`])。
            if !path.is_empty() {
                if let Some(MangleType::Template { name: tn, args: ta }) = path
                    .first()
                    .and_then(|seg| params.iter().position(|p| p == seg))
                    .and_then(|idx| args.get(idx))
                {
                    let mut tail: Vec<TplSegment> = Vec::with_capacity(path.len() - 1);
                    let mut plain = true;
                    for seg in &path[1..] {
                        // 中间段自己又绑定 template-id 时 `TplSegment` 无法表达它的
                        // 实参表 —— 保持原形状, 不猜 (与旧行为一致的如实失败)。
                        if params.iter().any(|p| p == seg) {
                            plain = false;
                            break;
                        }
                        tail.push(TplSegment::new(seg.clone()));
                    }
                    if plain {
                        return CppExpr::TplStaticAccess {
                            name: tn.clone(),
                            args: ta.clone(),
                            tail,
                            member: name.clone(),
                        };
                    }
                }
            }
            let mut new_path = Vec::with_capacity(path.len());
            for seg in path {
                match params
                    .iter()
                    .position(|p| p == seg)
                    .and_then(|idx| args.get(idx))
                {
                    Some(MangleType::Class(n)) => new_path.push(n.clone()),
                    _ => new_path.push(seg.clone()),
                }
            }
            CppExpr::QualifiedAccess(new_path, name.clone())
        },
        // 模板**类型**参数在值语境中以类型名使用时 (如 `new T` 的类型段、
        // 类型位置引用) 替换为实际类名。非类型形参 (`template<int N>` 里的
        // `N`) 在值语境里就是那个常量: 不替换会让实例化出来的成员体留下
        // 裸 `N`, sema 报 `undeclared identifier: N` (g++ 同一位置正常)。
        // 标量**类型**实参 (如 `MangleType::Int`) 仍不替换 —— 它是类型不是值。
        CppExpr::Ident(name) => {
            if let Some(idx) = params.iter().position(|p| p == name) {
                match args.get(idx) {
                    Some(MangleType::Class(n)) => return CppExpr::Ident(n.clone()),
                    Some(MangleType::NonType(v)) => return CppExpr::IntLit(*v),
                    _ => {},
                }
            }
            e.clone()
        },
        // 字面量 / 模板名等无需替换
        other => other.clone(),
    }
}

/// 递归替换语句内的模板形参类型
pub fn substitute_stmt(s: &CppStmt, params: &[String], args: &[MangleType]) -> CppStmt {
    match s {
        CppStmt::Expr(e) => CppStmt::Expr(substitute_expr(e, params, args)),
        CppStmt::Return(e) => CppStmt::Return(e.as_ref().map(|x| substitute_expr(x, params, args))),
        CppStmt::If { cond, then, els } => CppStmt::If {
            cond: substitute_expr(cond, params, args),
            then: Box::new(substitute_body(then, params, args)),
            els: els
                .as_ref()
                .map(|x| Box::new(substitute_body(x, params, args))),
        },
        CppStmt::IfConstexpr { cond, then, els } => CppStmt::IfConstexpr {
            cond: substitute_expr(cond, params, args),
            then: Box::new(substitute_body(then, params, args)),
            els: els
                .as_ref()
                .map(|x| Box::new(substitute_body(x, params, args))),
        },
        CppStmt::While { cond, body } => CppStmt::While {
            cond: substitute_expr(cond, params, args),
            body: Box::new(substitute_body(body, params, args)),
        },
        CppStmt::For {
            init,
            cond,
            step,
            body,
        } => CppStmt::For {
            init: init
                .as_ref()
                .map(|x| Box::new(substitute_stmt(x, params, args))),
            cond: cond.as_ref().map(|x| substitute_expr(x, params, args)),
            step: step
                .as_ref()
                .map(|x| Box::new(substitute_stmt(x, params, args))),
            body: Box::new(substitute_body(body, params, args)),
        },
        CppStmt::Block(b) => CppStmt::Block(substitute_body(b, params, args)),
        // [stmt.rangefor]/1: 三条子项 (声明 / 范围表达式 / 体) 都可能提到形参;
        // 与 `DoWhile` 同一条教训 —— 落进 `other` 就是整段不代入。
        CppStmt::RangeFor {
            decl,
            range_expr,
            body,
            span,
        } => CppStmt::RangeFor {
            decl: Box::new(substitute_stmt(decl, params, args)),
            range_expr: Box::new(substitute_expr(range_expr, params, args)),
            body: Box::new(substitute_body(body, params, args)),
            span: span.clone(),
        },
        // D260: 块作用域 typedef 的目标类型同样是**依赖**的 (`typedef std::pair<T *, U *>
        // pair_t;`), 实例化时必须代入实参 —— 别名一旦留成形参名, 下游没有任何一处能
        // 把它折回真类型 (使用点写的是别名名, 不是 `T`)。
        CppStmt::Typedef { names } => CppStmt::Typedef {
            names: names
                .iter()
                .map(|(n, ty, cv)| (n.clone(), substitute_type(ty, params, args), *cv))
                .collect(),
        },
        CppStmt::ThisMember(n, inner) => {
            CppStmt::ThisMember(n.clone(), Box::new(substitute_stmt(inner, params, args)))
        },
        CppStmt::LocalVar {
            ty,
            name,
            init,
            is_volatile,
            is_const,
            ..
        } => {
            // M53: 局部变量**遮蔽**同名模板形参时整条不再替换 (`int N = 1;` 的
            // 初始化式按 C++ 作用域规则已经指向新变量)。
            if params.iter().any(|p| p == name) {
                return CppStmt::LocalVar {
                    ty: ty.clone(),
                    name: name.clone(),
                    init: init.clone(),
                    is_volatile: *is_volatile,
                    is_const: *is_const,

                    qual_path: None,
                };
            }
            CppStmt::LocalVar {
                ty: substitute_type(ty, params, args),
                name: name.clone(),
                init: init.as_ref().map(|x| substitute_expr(x, params, args)),
                is_volatile: *is_volatile,
                is_const: *is_const,

                qual_path: None,
            }
        },
        CppStmt::StaticLocal {
            ty,
            name,
            init,
            is_volatile,
            is_const,
            ..
        } => CppStmt::StaticLocal {
            ty: substitute_type(ty, params, args),
            name: name.clone(),
            init: init.as_ref().map(|x| substitute_expr(x, params, args)),
            is_volatile: *is_volatile,
            is_const: *is_const,

            qual_path: None,
        },
        CppStmt::LocalVarList { spec, declarators } => {
            // 共享的 decl-specifier 替换一次; 每个 declarator 只替换自己的初始化式
            // (`*` / `&` / `[N]` 层级不携带模板名, 原样保留)。
            // 某个 declarator 的**名字遮蔽**了同名模板形参时, 它的初始化式
            // 按 C++ 作用域规则已经指向新变量, 那条不再替换。
            CppStmt::LocalVarList {
                spec: DeclSpec {
                    ty: substitute_type(&spec.ty, params, args),
                    is_static: spec.is_static,
                    is_volatile: spec.is_volatile,
                    is_const: spec.is_const,

                    qual_path: None,
                },
                declarators: declarators
                    .iter()
                    .map(|d| InitDeclarator {
                        layers: d.layers.clone(),
                        array_dims: d.array_dims.clone(),
                        fn_params: d.fn_params.clone(),
                        name: d.name.clone(),
                        init: if params.iter().any(|p| p == &d.name) {
                            d.init.clone()
                        } else {
                            d.init.as_ref().map(|x| substitute_expr(x, params, args))
                        },
                        bit_width: d.bit_width.clone(),
                        top_cv: d.top_cv,
                        alias_name: d.alias_name.clone(),
                        is_weak: d.is_weak,
                    })
                    .collect(),
            }
        },
        CppStmt::Try { body, catches } => CppStmt::Try {
            body: Box::new(substitute_body(body, params, args)),
            catches: catches
                .iter()
                .map(|c| crate::cpp::parser::CatchClause {
                    ty: c.ty.as_ref().map(|t| substitute_type(t, params, args)),
                    name: c.name.clone(),
                    body: substitute_body(&c.body, params, args),
                })
                .collect(),
        },
        CppStmt::Throw(e) => CppStmt::Throw(e.as_ref().map(|x| substitute_expr(x, params, args))),
        // D439: 带子语句 / 表达式的语句一条都不能落进下面的 `other => other.clone()`:
        // 模板实例化时整棵子树原样留下形参名, sema 在体内撞 `'T' not found in
        // qualified name` 时才报错, 错误点离「哪条语句没代入」隔着几层。实测
        // `gcc/hash-table.h:886` 的 `expand` 把 `Descriptor::hash (x)` 写在
        // `do { … } while (p < olimit);` 里, 整段体被克隆, 于是每只 generator TU
        // 都停在 `'Descriptor' not found in qualified name (使用点: expand)`。
        CppStmt::DoWhile { body, cond } => CppStmt::DoWhile {
            body: Box::new(substitute_body(body, params, args)),
            cond: substitute_expr(cond, params, args),
        },
        CppStmt::Labeled { label, stmt } => CppStmt::Labeled {
            label: label.clone(),
            stmt: Box::new(substitute_stmt(stmt, params, args)),
        },
        CppStmt::Switch {
            expr,
            prologue,
            arms,
            label_spans,
        } => CppStmt::Switch {
            expr: substitute_expr(expr, params, args),
            prologue: substitute_body(prologue, params, args),
            arms: arms
                .iter()
                .map(|(e, b)| {
                    (
                        e.as_ref().map(|x| substitute_expr(x, params, args)),
                        substitute_body(b, params, args),
                    )
                })
                .collect(),
            label_spans: label_spans.clone(),
        },
        // D216: 块作用域 `extern` 承载的仍是一条声明语句, 代入规则与它本体一致。
        CppStmt::ExternDecl(inner) => {
            CppStmt::ExternDecl(Box::new(substitute_stmt(inner, params, args)))
        },
        // [dcl.struct.bind]/1: 结构化绑定的类型与初始化式都可能提到形参。
        CppStmt::StructuredBinding {
            names,
            ty,
            init,
            is_volatile,
        } => CppStmt::StructuredBinding {
            names: names.clone(),
            ty: substitute_type(ty, params, args),
            init: substitute_expr(init, params, args),
            is_volatile: *is_volatile,
        },
        CppStmt::CoAwait(e) => CppStmt::CoAwait(substitute_expr(e, params, args)),
        CppStmt::CoYield(e) => CppStmt::CoYield(substitute_expr(e, params, args)),
        CppStmt::CoReturn(e) => {
            CppStmt::CoReturn(e.as_ref().map(|x| substitute_expr(x, params, args)))
        },
        CppStmt::Decl(d) => CppStmt::Decl(substitute_decl(d, params, args, None)),
        // GNU asm 语句的操作数表达式随模板实例化一起代入 (模板串 / 约束 / clobber
        // 是字面量, 不携带模板形参, 原样保留)。
        CppStmt::Asm {
            asm_str,
            volatile,
            outputs,
            inputs,
            clobbers,
        } => CppStmt::Asm {
            asm_str: asm_str.clone(),
            volatile: *volatile,
            outputs: outputs
                .iter()
                .map(|o| crate::cpp::parser::CppAsmOperand {
                    name: o.name.clone(),
                    constraint: o.constraint.clone(),
                    expr: substitute_expr(&o.expr, params, args),
                })
                .collect(),
            inputs: inputs
                .iter()
                .map(|o| crate::cpp::parser::CppAsmOperand {
                    name: o.name.clone(),
                    constraint: o.constraint.clone(),
                    expr: substitute_expr(&o.expr, params, args),
                })
                .collect(),
            clobbers: clobbers.clone(),
        },
        other => other.clone(),
    }
}

/// 递归替换语句体
///
/// [basic.scope.block] / [dcl.typedef]/1: 体内声明的 `typedef` 别名对**其后**的
/// 语句可见, 且别名不是类型身份的一部分 —— 实例化时必须把使用点折成目标类型。
/// 否则 `operator*` 体里的
/// `typedef POLY_CONST_COEFF (Ca, Cb) C; poly_int<N, C> r;`
/// 代入 `N/Ca/Cb` 后会留下 `poly_int<1, C>` (C 是**局部别名**, 不是模板形参),
/// 下游按字面名求类实例/常量/布局, 只能报 `unknown class type: C`。
///
/// 实现方式是把活动别名并进**同一条替换表** (`params/args`), 复用
/// [`substitute_type`] / [`substitute_expr`] 唯一的那份名字→类型代入逻辑:
/// - 别名压在原表**之前** ⇒ 内层声明遮蔽同名外层绑定 ([basic.scope.hiding]);
/// - 每遇到一条 `CppStmt::Typedef` 就先代入它的目标, 再把 (名 → 目标) 加进活动表,
///   于是同一条语句内部的先后、以及块的进出都逐字跟随语句次序;
/// - 块作用域类/枚举定义会遮蔽同名别名 ([basic.scope.block]), 这里把该名从活动表
///   移除后再代入定义本体。
pub fn substitute_body(b: &CppBody, params: &[String], args: &[MangleType]) -> CppBody {
    // 活动别名 = 本层体里**已声明**的 typedef, 按声明序 (后面的同名项遮蔽前面的)。
    let mut active: Vec<(String, MangleType)> = Vec::new();
    // 被本层块作用域类型定义遮蔽的名字: 外层别名不再代入它们。
    let mut shadowed: Vec<String> = Vec::new();
    let with_aliases =
        |active: &[(String, MangleType)], shadowed: &[String]| -> (Vec<String>, Vec<MangleType>) {
            let mut p: Vec<String> = Vec::with_capacity(params.len() + active.len());
            let mut a: Vec<MangleType> = Vec::with_capacity(args.len() + active.len());
            // 逆序 = 后声明的在前, 与 [`substitute_type`] 的「首个匹配获胜」配套。
            for (n, t) in active.iter().rev() {
                p.push(n.clone());
                a.push(t.clone());
            }
            for (n, t) in params.iter().zip(args.iter()) {
                if shadowed.iter().any(|s| s == n) {
                    continue;
                }
                p.push(n.clone());
                a.push(t.clone());
            }
            (p, a)
        };
    let mut stmts = Vec::with_capacity(b.stmts.len());
    for s in &b.stmts {
        // 别名声明: 先按**当前**别名表代入目标, 再把新别名加进活动表。
        if let CppStmt::Typedef { names } = s {
            let mut resolved: Vec<(String, MangleType, CvBits)> = Vec::with_capacity(names.len());
            for (n, ty, cv) in names {
                let (p, a) = with_aliases(&active, &shadowed);
                let target = substitute_type(ty, &p, &a);
                // 同一条 typedef 内的后续名字看见前面刚声明的别名。
                active.retain(|(an, _)| an != n);
                active.push((n.clone(), target.clone()));
                resolved.push((n.clone(), target, *cv));
            }
            stmts.push(CppStmt::Typedef { names: resolved });
            continue;
        }
        if let CppStmt::Decl(CppDecl::Typedef {
            target,
            name,
            body_cv,
        }) = s
        {
            let (p, a) = with_aliases(&active, &shadowed);
            let target = substitute_type(target, &p, &a);
            active.retain(|(an, _)| an != name);
            active.push((name.clone(), target.clone()));
            stmts.push(CppStmt::Decl(CppDecl::Typedef {
                target,
                name: name.clone(),
                body_cv: *body_cv,
            }));
            continue;
        }
        // 块作用域类型定义与同名别名互相遮蔽: 定义之后 (以及定义体内), 该名不再是别名。
        for n in body_scope_type_def_names(s) {
            if !shadowed.contains(&n) {
                shadowed.push(n.clone());
            }
            active.retain(|(an, _)| an != &n);
        }
        let (p, a) = with_aliases(&active, &shadowed);
        stmts.push(substitute_stmt(s, &p, &a));
    }
    CppBody {
        stmts,
        is_decl: b.is_decl,
    }
}

/// 一条语句在**当前块作用域**里引入的类型名 (块作用域类/枚举定义)。
/// 这些名字会遮蔽同名的外层 typedef 别名 ([basic.scope.block])。
fn body_scope_type_def_names(s: &CppStmt) -> Vec<String> {
    match s {
        CppStmt::Decl(CppDecl::Class(c)) => vec![c.name.clone()],
        CppStmt::Decl(CppDecl::Enum { name, .. }) => vec![name.clone()],
        _ => Vec::new(),
    }
}

/// 类模板的**注入类名**候选集合.
///
/// C++ 里类模板 `std::vector` 的类体内, 名字 `vector` 本身就是个类型名
/// (injected-class-name), 等价于 `std::vector<T>`. 它**不是**模板形参,
/// 因此通用的形参替换覆盖不到. 实例化时必须把它也绑到实例类名,
/// 否则 `vector(const vector& other)` 会留下裸的 `Class("vector")`,
/// sema 报 "unknown class type: vector".
///
/// 返回全名 + (若带命名空间限定) 去限定符短名, 因为 parser 对
/// `std::vector` 与 `vector` 两种写法可能产出不同的名字形态.
fn injected_class_names(name: &str) -> Vec<String> {
    let mut out = vec![name.to_string()];
    if let Some(short) = name.rsplit("::").next() {
        if short != name && !short.is_empty() {
            out.push(short.to_string());
        }
    }
    out
}

/// D602 [temp.inst]/1 + [dcl.enum]/2: 成员枚举量的**初值文本**里的非类型模板形参必须
/// 跟着实例化代入。
///
/// 为什么这一格只能在**文本**位上做、而别处都走 AST: 枚的 `variants` 是 parser 直接交出的
/// token 文本 (`parser.rs` 里那句 `v.join(" ")`), 不是 `CppExpr`, 所以「形参名 → 实参」那
/// 唯一一份判据 (`substitute_expr` 的 `Ident` 臂) 管不到它。代换因此按**整 token 相等**做,
/// 绝不做子串匹配 —— 子串会把 `'V'` / `0xVL` 这类 token 里的字母读成形参名。两处刻意的
/// **不**代换:
///  * 相邻 token 是 `::` ⇒ 这个名字是限定名的一段 (`N :: value`), 不是裸形参; 与 `substitute_expr`
///    只代换 `Ident`、不动 `QualifiedAccess` 的规则同一口径。
///  * 实参不是 [`MangleType::NonType`] ⇒ 那是类型形参, 或还没折出来的依赖式 (`NtExpr`)。
///    交回原样, 让 `Sema::register_enum` 走 `D598` 那句「有一条初值折不出就维持旧口径」的
///    **响亮**分支, 而不是在这里猜一个值、把静默错布局引进来。
fn substitute_variant_inits(
    variants: &[(String, Option<String>)],
    params: &[String],
    args: &[MangleType],
) -> Vec<(String, Option<String>)> {
    variants
        .iter()
        .map(|(name, init)| {
            let init = init.as_ref().map(|text| {
                let toks: Vec<&str> = text.split(' ').collect();
                toks.iter()
                    .enumerate()
                    .map(|(i, t)| {
                        let qualified =
                            (i > 0 && toks[i - 1] == "::") || toks.get(i + 1) == Some(&"::");
                        if !qualified {
                            if let Some(idx) = params.iter().position(|p| p == t) {
                                if let Some(MangleType::NonType(v)) = args.get(idx) {
                                    return v.to_string();
                                }
                            }
                        }
                        (*t).to_string()
                    })
                    .collect::<Vec<String>>()
                    .join(" ")
            });
            (name.clone(), init)
        })
        .collect()
}

/// 递归替换声明内的模板形参类型
/// class_rename: 类模板实例化时新的类名 (成员函数/ctor 的 class 字段同步改写)
pub fn substitute_decl(
    d: &CppDecl,
    params: &[String],
    args: &[MangleType],
    class_rename: Option<&str>,
) -> CppDecl {
    /// 把被函数形参**遮蔽**的模板形参从替换表里摘掉 (params/args 下标
    /// 对齐关系保持不变): `template<int N> struct S { int f(int N) { return N; } }`
    /// 体里的 `N` 是那个形参, 不是模板实参.
    fn shield_params(
        params: &[String],
        args: &[MangleType],
        shadowing: &[String],
    ) -> (Vec<String>, Vec<MangleType>) {
        let mut p = Vec::with_capacity(params.len());
        let mut a = Vec::with_capacity(params.len());
        for (i, name) in params.iter().enumerate() {
            if shadowing.iter().any(|s| s == name) {
                continue;
            }
            if let Some(x) = args.get(i) {
                p.push(name.clone());
                a.push(x.clone());
            }
        }
        (p, a)
    }

    /// 函数体替换表 = 原表去掉被形参遮蔽的条目
    fn body_subst(
        params: &[String],
        args: &[MangleType],
        fn_ps: &[(String, MangleType)],
    ) -> (Vec<String>, Vec<MangleType>) {
        let names: Vec<String> = fn_ps.iter().map(|(n, _)| n.clone()).collect();
        shield_params(params, args, &names)
    }

    match d {
        CppDecl::Class(c) => {
            let new_name = class_rename
                .map(|n| n.to_string())
                .unwrap_or_else(|| c.name.clone());
            // 类模板实例化时把**注入类名** (injected-class-name) 也绑到
            // 实例名: `vector(const vector& other)` 里的 `vector` 不是模板形参,
            // 不绑就漏下 `Class("vector")`, sema 报 "unknown class type: vector".
            // 追加在形参表末尾 → 原有 T/U → 实参 的下标对齐关系不变.
            let (mem_params, mem_args) = match class_rename {
                Some(new) => {
                    let mut p = params.to_vec();
                    let mut a = args.to_vec();
                    for n in injected_class_names(&c.name) {
                        if p.contains(&n) {
                            continue;
                        }
                        p.push(n);
                        a.push(MangleType::Class(new.to_string()));
                    }
                    (p, a)
                },
                None => (params.to_vec(), args.to_vec()),
            };
            // D115: `class_rename` 只描述**本次实例化的那一个类**。旧实现把它一路
            // 传进递归, 于是类体里的嵌套类 (`CppDecl::Class`) 被改名成**与外层同名**
            // (`struct he` -> `__dcc_template_mp_int`)、嵌套类自己的成员函数 / ctor 的
            // `class` 字段也被记成外层类, 而体内 `he h;` 用的还是源短名 -> 实例体里
            // 残留一个从未登记的类名, sema 报 `unknown class type: he` (GCC
            // `hash-map.h:42-47` 的 `hash_entry` 一族 = generator 20/34 TU 首错)。
            // 两步一起修: (a) 给每个嵌套类算**自己的**实例名 (见
            // [`nested_instance_name`]) 并在递归时改传那个名字; (b) 把「源短名 ->
            // 嵌套实例名」按 M51 注入名的同一 posture 追加到替换表尾 (下标对齐关系
            // 不变), 使体内 / 成员函数签名 / typedef 目标里的旧短名一并改写。
            // 只在真正实例化 (`class_rename.is_some()`) 时改名: 非模板类、以及模板
            // **源**体都不动, 因此对现已正确的路径零影响。
            // 占用判定必须在**建表时**就做, 不能只在追加替换表时 `continue`: 后者只挡住
            // 替换表, 嵌套类自身 (name / `Ctor.class` / `Dtor.class` / 访问表键) 仍会被改成
            // 嵌套实例名, 于是体内旧名、成员归属、访问键三处索引彼此不一致 (f9 M1)。
            // 注: 这类占用本身在合法 C++ 里不成立 —— [temp.local] 禁止在模板形参作用域内
            // 重名声明, 嵌套类也不能与外层类同名; GCC 15.3 对两者直接报错
            // (`shadows template parameter` / `has the same name as the class in which it is
            // declared`, 实测 `.work_tmp/d115/r1_param_shadow.cpp` / `r2_self_shadow.cpp`,
            // 加 `-Wno-template-body` 也仍在实例化时报 `instantiating erroneous template`),
            // 因此这条纯粹是防御。防御的口径是**整条不动** (不进替换表 / 不改访问表键 /
            // 递归也不继承外层改名), 嵌套类及其成员全部留着源短名、自洽地登记成一个普通
            // 类; 只挡其中一处就会留下半态。
            let nested: Vec<(String, String)> = if class_rename.is_some() {
                let mut out: Vec<(String, String)> = Vec::new();
                let mut used: Vec<String> = mem_params.clone();
                for m in &c.members {
                    // D122: 嵌套的**成员模板类**与嵌套类同一条改名规则 —— 它过去落在
                    // `_ => substitute_decl(m, …, class_rename)` 那一臂, 内层类**继承了外层的
                    // 实例名** (`traits<int>` 里的 `init_cast` 也叫 `__dcc_template_traits_int`),
                    // 于是 (1) 同一作用域登记两枚同名实体, (2) 限定链上「按短名找那枚成员
                    // 模板」永远对不上 —— `X<a>::Y<b>::type` 整条折不动 (实测 generator 榜首
                    // 13 枚 TU 的 `undeclared tpl static access: init_cast`,
                    // `gcc/poly-int.h:471-472`)。
                    let inner = match m {
                        CppDecl::Class(c) => Some(c.name.clone()),
                        CppDecl::Template { decl, .. } => match &**decl {
                            CppDecl::Class(c) => Some(c.name.clone()),
                            _ => None,
                        },
                        // D591 [dcl.enum]/2 + [class.keys]/2: 类体里的 `enum E {…};` 引入的
                        // 是**类型名**, 与嵌套类同一地位, 因此实例体里也按同一座编码器摊平。
                        // 从前只有类进这张表, 于是限定链末跳落在枚举上时交回裸短名
                        // (`typename traits<T>::from_int` → `Class("from_int")`), 能否解出
                        // 全看那枚实例的体先没先被登记过。
                        CppDecl::Enum { name, .. } if !name.is_empty() => Some(name.clone()),
                        _ => None,
                    };
                    if let Some(name) = inner {
                        if used.iter().any(|x| x == &name) {
                            continue;
                        }
                        used.push(name.clone());
                        // D617: 本级替换的**旧类名**已是实例名时, 嵌套实体的存储名带着
                        // 上一层的实例前缀 (`{旧类名}_{源短名}`)。再接一次新前缀会把上一层
                        // 前缀夹在中间 (`…_Inner_n1_…_Box_n2_Inner_Innermost`), 链下行按
                        // 「新类名 + 源短名」重新拼名就永远对不上 (实测三级链
                        // `Box<2>::Inner<1>::Innermost<1>` 在第二段断链)。源短名从存储名
                        // 里剥回来, 命名仍走同一座编码器。
                        let short = re_base_nested_name(&c.name, &name);
                        let nn = nested_instance_name(&new_name, short);
                        out.push((name, nn));
                    }
                }
                out
            } else {
                Vec::new()
            };
            let (mem_params, mem_args) = if nested.is_empty() {
                (mem_params, mem_args)
            } else {
                let mut p = mem_params;
                let mut a = mem_args;
                for (old, nn) in &nested {
                    p.push(old.clone());
                    a.push(MangleType::Class(nn.clone()));
                }
                (p, a)
            };
            let nested_rename_of = |name: &str| -> Option<&str> {
                nested
                    .iter()
                    .find(|(old, _)| old == name)
                    .map(|(_, nn)| nn.as_str())
            };
            // 访问表按**成员名**索引 (G22), 键的来源有三种都得跟着名字走:
            //   • 嵌套类那条: 源短名 -> 嵌套实例名;
            //   • 本类 ctor 那条: 键就是类名 (`member_access_key` 对 Ctor 取 `class`);
            //   • 本类 dtor 那条: 键是 `~类名`。
            // 不同步就会与改名后的成员失配, 可见性退回默认 (`class` 内 = private),
            // 嵌套类的公开成员在实例里会被误判不可访问。
            // 另两种能出现在 `member_access` 里的键形态 (`Typedef` 取 typedef **名**、
            // `Using` 取 `path.last()`) 本站刻意不动: 它们要与嵌套类源短名撞上, 就等于
            // 在同一类作用域里用同一个名字既声明嵌套类又声明别名 / using 声明, 那是
            // 重声明冲突的非法程序 (且 `substitute_decl` 也不改 typedef/using 的名字),
            // 改键只会让键与被键索引的成员名更对不上。
            let dtor_key = format!("~{}", c.name);
            let renamed_access: Vec<(String, _)> = c
                .member_access
                .iter()
                .map(|(n, acc)| {
                    let key = if let Some(nn) = nested_rename_of(n) {
                        nn.to_string()
                    } else if n == &c.name {
                        new_name.clone()
                    } else if n == &dtor_key {
                        format!("~{new_name}")
                    } else {
                        n.clone()
                    };
                    (key, *acc)
                })
                .collect();
            CppDecl::Class(ClassDecl {
                name: new_name,
                align: Vec::new(),
                is_struct: c.is_struct,
                is_union: c.is_union,
                bases: substitute_base_specs(&c.bases, &mem_params, &mem_args),
                members: c
                    .members
                    .iter()
                    .map(|m| match m {
                        // 嵌套类: 递归时传它**自己的**实例名。命中占用而被整条放弃的
                        // 嵌套类传 `None` (而不是外层的 `class_rename`) —— 否则它就
                        // 被改名成**与外层同名**, 正是本站要关的那个缺陷形状 (两个同名
                        // 实体登记)。“整条不动”必须三处一起不动: 不进替换表、不改访问
                        // 表键、也不继承外层改名。
                        CppDecl::Class(inner) => substitute_decl(
                            m,
                            &mem_params,
                            &mem_args,
                            nested_rename_of(&inner.name),
                        ),
                        // D122: 成员模板类走**同一份** `nested` 表 (上一条的建表口径),
                        // 不再继承外层改名。表里没有这一项 (被占用而整条不动) 时才退回
                        // 既有语义 —— 那种形状本身是非法程序, 由别处如实拒绝。
                        CppDecl::Template { decl, .. } => match &**decl {
                            CppDecl::Class(inner) => substitute_decl(
                                m,
                                &mem_params,
                                &mem_args,
                                nested_rename_of(&inner.name).or(class_rename),
                            ),
                            _ => substitute_decl(m, &mem_params, &mem_args, class_rename),
                        },
                        // 成员**模板**类 (`CppDecl::Template { decl: Class }`) 不在 `nested`
                        // 表里 (它不是直接的 `CppDecl::Class`), 因此沿用外层 `class_rename`
                        // = 修前语义, 实例体内以短名引用它会留 `unknown class type: K`。
                        // 这条是 D115 f2 矩阵 f9 实测登记的正交缺陷 (**D122**), 单站单根因,
                        // 不并入本站修法; 方向是干净拒绝, 不是静默错值。
                        // D591: 成员枚举走**同一张** `nested` 表 —— 只有**类型名**跟着摊平,
                        // 枚举项**名** (`variants` 的第一元) 原样留着: 改名覆盖的是
                        // [temp.local]/1 里「嵌套类型名在外层类作用域中就是那个名字」这一对
                        // 拼写, 而枚举项是另一格 (D117 那一族), 不在本条轴上。
                        // D602: 但 `variants` 的**初值文本**是依赖表达式, 与 `MemberVar` 的
                        // 初值同一格 —— 实例体里留着裸 `V` 就等于宣称这枚枚举量还没求出值。
                        // 旧臂把整条 `variants` 原样 clone (匿名枚那一形更是直接 `m.clone()`
                        // 整条不动), 于是 `template <int V> struct Box { enum { got = V }; }`
                        // 的 `Box<7>::got` 读回 0 (g++ 读 7) 而只留一条不阻断的
                        // `[enum] initializer of 'got' is not an integer constant expression: V`
                        // ⇒ **静默错值**, 并且顺带把 `D598` 那条「按枚举量的值定非固定底层类型」
                        // 喂上假值 (值都对了, 底层宽度与符号性才可能对)。
                        CppDecl::Enum {
                            name,
                            scoped,
                            underlying,
                            variants,
                        } => {
                            let variants =
                                substitute_variant_inits(variants, &mem_params, &mem_args);
                            match nested_rename_of(name) {
                                Some(nn) => CppDecl::Enum {
                                    name: nn.to_string(),
                                    scoped: *scoped,
                                    underlying: underlying.clone(),
                                    variants,
                                },
                                // 被占用而**类型名**整条不动的那一形: 与嵌套类同一 posture,
                                // 留源短名。初值代换不在这一 posture 的保护范围里 —— 它改的
                                // 不是名字, 而匿名枚 (`name` 为空) 恰恰只会走到这里。
                                None => CppDecl::Enum {
                                    name: name.clone(),
                                    scoped: *scoped,
                                    underlying: underlying.clone(),
                                    variants,
                                },
                            }
                        },
                        _ => substitute_decl(m, &mem_params, &mem_args, class_rename),
                    })
                    .collect(),
                // 访问表同步见上面 `renamed_access` (三种键都按新名重登记)。
                member_access: renamed_access,
            })
        },
        CppDecl::FreeFn {
            ret,
            name,
            params: ps,
            body,
            is_noexcept,
            trailing_ret_type,
            is_static,
            param_defaults,
            is_const,
            is_volatile,
            alias_name,
            is_weak,
            ..
        } => CppDecl::FreeFn {
            ret: substitute_type(ret, params, args),
            name: name.clone(),
            params: ps
                .iter()
                .map(|(n, t)| (n.clone(), substitute_type(t, params, args)))
                .collect(),
            // D387: 单态化要**代入**默认实参表达式 (它们可以提到模板形参 `T`),
            // 旁路丢掉这张表就等于把「少给尾部实参」的调用退回读垃圾槽。
            param_defaults: param_defaults
                .iter()
                .map(|d| ParamDefault {
                    leaf: d.leaf.as_ref().map(|e| substitute_expr(e, params, args)),
                    raw: d.raw.as_ref().map(|e| substitute_expr(e, params, args)),
                })
                .collect(),
            body: {
                let (bp, ba) = body_subst(params, args, ps);
                substitute_body(body, &bp, &ba)
            },
            is_noexcept: *is_noexcept,
            trailing_ret_type: trailing_ret_type.clone(),
            // D-LINKAGE: 本函数是**模板实例化**的替换真源, 产物是特化实体:
            // [temp.inst]/1 + [basic.link]/6 给函数模板特化模糊链接 (与源模板写没
            // 写 `inline` 无关) => STB_WEAK。dcc 实测两个 TU 各自单态化同一模板时,
            // 改前发两份强 `T __dcc_tplfn_*` 直接 multiple definition。
            // 源模板的 `static` (内部链接) 仍优先, 故 is_static 原样带过。
            is_static: *is_static,
            is_inline: true,
            // D426: 类体内成员模板的尾缀 cv 原样代入 —— 物化回成员函数时它是
            // `const` 对象上调用是否合法的判据 (不能在这一步丢)。
            is_const: *is_const,
            is_volatile: *is_volatile,
            alias_name: alias_name.clone(),
            is_weak: *is_weak,
        },
        CppDecl::MemberFn {
            class,
            ret,
            name,
            params: ps,
            body,
            is_virtual,
            is_override,
            is_const,
            is_final,
            is_noexcept,
            is_volatile,
            is_friend,
            is_static,
            is_inline: _,
            param_defaults,
            is_pure_virtual,
        } => {
            let new_class = class_rename
                .map(|n| n.to_string())
                .unwrap_or_else(|| class.clone());
            CppDecl::MemberFn {
                class: new_class,
                ret: substitute_type(ret, params, args),
                param_defaults: param_defaults
                    .iter()
                    .map(|d| ParamDefault {
                        leaf: d.leaf.as_ref().map(|e| substitute_expr(e, params, args)),
                        raw: d.raw.as_ref().map(|e| substitute_expr(e, params, args)),
                    })
                    .collect(),
                name: name.clone(),
                params: ps
                    .iter()
                    .map(|(n, t)| (n.clone(), substitute_type(t, params, args)))
                    .collect(),
                body: {
                    let (bp, ba) = body_subst(params, args, ps);
                    substitute_body(body, &bp, &ba)
                },
                is_virtual: *is_virtual,
                is_override: *is_override,
                is_const: *is_const,
                is_final: *is_final,
                is_noexcept: *is_noexcept,
                is_volatile: *is_volatile,
                is_friend: *is_friend,
                is_static: *is_static,
                // 实例化产物: 模糊链接 (见上面 FreeFn 臂的同一依据)。
                is_inline: true,
                // D578: 改写/实例化/合并不动「这条声明写的是 `= 0`」这一位。
                is_pure_virtual: *is_pure_virtual,
            }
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
            is_inline: _,
            is_ctor_template,
            is_defaulted,
        } => {
            let new_class = class_rename
                .map(|n| n.to_string())
                .unwrap_or_else(|| class.clone());
            CppDecl::Ctor {
                class: new_class,
                params: ps
                    .iter()
                    .map(|(n, t)| (n.clone(), substitute_type(t, params, args)))
                    .collect(),
                // D392: 默认实参里的模板形参同样要换成实参 (实例化产物的默认表
                // 与形参表保持同一身份)。
                param_defaults: {
                    let (bp, ba) = body_subst(params, args, ps);
                    param_defaults
                        .iter()
                        .map(|d| crate::cpp::parser::ParamDefault {
                            leaf: d.leaf.as_ref().map(|e| substitute_expr(e, &bp, &ba)),
                            raw: d.raw.as_ref().map(|e| substitute_expr(e, &bp, &ba)),
                        })
                        .collect()
                },
                inits: {
                    let (bp, ba) = body_subst(params, args, ps);
                    inits
                        .iter()
                        .map(|i| crate::cpp::parser::CppCtorInit {
                            // D425: mem-initializer-id 也是**依赖名**, 必须在同一个实例化
                            // 语境里代入实参 (判据见 [`substitute_init_id`])。注意用的是
                            // **外层**表 `params/args` 而不是 `bp/ba`: id 不在函数体作用域里,
                            // 形参表不遮蔽它 ([temp.local] 禁止形参与类形参同名)。
                            name: substitute_init_id(&i.name, params, args),
                            // D436: id 写成 template-id 时, 实参表在这里只代入依赖名、
                            // **保持 Some** —— 与 [`substitute_base_specs`] 对基类子句同一
                            // 处理: 摊成实例名是 native 类型替换那一层的事, 不在这里比字符串。
                            template_args: i.template_args.as_ref().map(|ta| {
                                ta.iter()
                                    .map(|t| substitute_type(t, params, args))
                                    .collect()
                            }),
                            args: i
                                .args
                                .iter()
                                .map(|e| substitute_expr(e, &bp, &ba))
                                .collect(),
                            braces: i.braces,
                        })
                        .collect()
                },
                body: {
                    let (bp, ba) = body_subst(params, args, ps);
                    substitute_body(body, &bp, &ba)
                },
                is_virtual: *is_virtual,
                is_explicit: *is_explicit,
                is_noexcept: *is_noexcept,
                is_inline: true,
                // D438: 类模板体外层实例化不改「这枚成员构造是不是构造模板的特化」——
                // 那一位在 `instantiate_ctor_at` 落, 这里只把源声明的身份克隆过来。
                is_ctor_template: *is_ctor_template,
                // D579: 同理, 实例化出来的构造与源声明是同一个实体, `= default` 位跟着走。
                is_defaulted: *is_defaulted,
            }
        },
        CppDecl::Dtor {
            class,
            body,
            is_virtual,
            is_noexcept,
            is_inline: _,
            is_defaulted,
            is_pure_virtual,
        } => {
            let new_class = class_rename
                .map(|n| n.to_string())
                .unwrap_or_else(|| class.clone());
            CppDecl::Dtor {
                class: new_class,
                body: substitute_body(body, params, args),
                is_virtual: *is_virtual,
                is_noexcept: *is_noexcept,
                is_inline: true,
                // D302: 实例化出来的析构与源体那一枚是同一个实体, `= default` 位跟着走。
                is_defaulted: *is_defaulted,
                // D578: 改写/实例化/合并不动「这条声明写的是 `= 0`」这一位。
                is_pure_virtual: *is_pure_virtual,
            }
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
            ty: substitute_type(ty, params, args),
            name: name.clone(),
            is_mutable: *is_mutable,
            is_volatile: *is_volatile,
            is_const: *is_const,
            // 静态性与类内初值都是声明的一部分: 丢掉 `static const T value = v;`
            // 初值就让 traits 的常量再也折不出来。初值本身也是**依赖表达式**,
            // 必须与类型同步代入 (`v` -> 实参值, `N * 2` -> `7 * 2`), 否则实例体里
            // 留下裸形参名, sema 求不出常量 (报 `identifier ... is not a value`)。
            is_static: *is_static,
            init: init.as_ref().map(|e| substitute_expr(e, params, args)),
            // 位宽不参与类型替换, 但绝不能在这条路上被吞掉 (见 `BitWidth`)。
            bit_width: bit_width.clone(),
            // D256: `alignas` 的类型实参是**依赖**的 (`alignas (T)`), 与字段类型同步
            // 代入; 常量实参原样带上。丢掉它 = 实例类的对齐要求凭空消失。
            align: align
                .iter()
                .map(|a| match a {
                    crate::cpp::parser::AlignSpec::Type(t) => {
                        crate::cpp::parser::AlignSpec::Type(substitute_type(t, params, args))
                    },
                    crate::cpp::parser::AlignSpec::Bytes(n) => {
                        crate::cpp::parser::AlignSpec::Bytes(*n)
                    },
                })
                .collect(),
        },
        CppDecl::OperatorFn {
            class,
            op,
            params: ps,
            body,
            ret,
            is_unary,
            is_static,
            is_inline: _,
            is_const,
            is_explicit,
            is_virtual,
            is_defaulted,
            is_pure_virtual,
        } => {
            let new_class = class_rename
                .map(|n| n.to_string())
                .or_else(|| class.clone());
            // 成员运算符没有内部链接这一位 (new_class 随后被移走, 先取)。
            let internal = new_class.is_none() && *is_static;
            CppDecl::OperatorFn {
                class: new_class,
                op: op.clone(),
                params: ps
                    .iter()
                    .map(|(n, t)| (n.clone(), substitute_type(t, params, args)))
                    .collect(),
                body: substitute_body(body, params, args),
                ret: substitute_type(ret, params, args),
                is_unary: *is_unary,
                // 成员运算符 (`class` 有值) 没有内部链接这一位, 见 parse_operator_fn。
                is_static: internal,
                is_inline: true,
                // D293: `this` 的 cv 与实参代入无关, 原样带进实例。
                is_const: *is_const,
                // D363: `explicit` 同理 —— 它是函数身份的一部分，代入实参不改变它。
                is_explicit: *is_explicit,
                // D571: 虚性同属成员身份，模板实例化不改写。
                is_virtual: *is_virtual,
                // D580: 「这条声明写着 `= default`」同属成员身份位，代入实参不改写
                // —— 实例的拷贝赋值仍是拷贝赋值。
                is_defaulted: *is_defaulted,
                // D578: 改写/实例化/合并不动「这条声明写的是 `= 0`」这一位。
                is_pure_virtual: *is_pure_virtual,
            }
        },
        CppDecl::Namespace { name, body } => CppDecl::Namespace {
            name: name.clone(),
            body: body
                .iter()
                .map(|x| substitute_decl(x, params, args, class_rename))
                .collect(),
        },
        // D160: inline namespace 体同样参与替换 (与 Namespace 同路)。
        CppDecl::InlineNamespace { name, body } => CppDecl::InlineNamespace {
            name: name.clone(),
            body: body
                .iter()
                .map(|x| substitute_decl(x, params, args, class_rename))
                .collect(),
        },
        // 嵌套模板声明: 保留 (实例化时按需再次实例化)
        CppDecl::Template {
            params: tp,
            decl: inner,
            requires,
            is_export,
            explicit_spec_args,
        } => CppDecl::Template {
            params: tp.clone(),
            decl: Box::new(substitute_decl(inner, params, args, class_rename)),
            requires: requires.clone(),
            is_export: *is_export,
            explicit_spec_args: explicit_spec_args.clone(),
        },
        // typedef 目标类型形参替换 (`typedef T type;` 在实例
        // 类中变为 `typedef <Arg> type;`, 供 TplMember 引用展开)
        // `D535`: 类型替换不改别名体的顶层 cv, 这一位跟着目标一起换进实例。
        CppDecl::Typedef {
            target,
            name,
            body_cv,
        } => CppDecl::Typedef {
            target: substitute_type(target, params, args),
            name: name.clone(),
            body_cv: *body_cv,
        },
        other => other.clone(),
    }
}

/// 实例化入口: 替换模板体内所有类型形参
/// class_rename: 类模板实例化时的新类名
pub fn instantiate_decl(
    decl: &CppDecl,
    params: &[String],
    args: &[MangleType],
    _orig_name: Option<&str>,
    _orig_args: &[MangleType],
) -> CppDecl {
    let rename = match decl {
        CppDecl::Class(_) => Some(instantiated_class_name(_orig_name.unwrap_or(""), _orig_args)),
        _ => None,
    };
    substitute_decl(decl, params, args, rename.as_deref())
}

#[cfg(test)]
mod tests {
    /// D425 形状件: mem-initializer-id 的实参代入只有**一处**, 且必须落在重建 Ctor 的那一臂。
    ///
    /// 钉这条形状的代价是实测出来的: 本站第一版把依赖名代入做成了「只有整串等于类形参、
    /// 且实参是 `MangleType::Class` 才换」, 于是 `generic_wide_int<wide_int_ref_storage
    /// <false,true>>` 的 `storage` (实参是一枚**特化**) 原样带过 —— 基类子句因为有
    /// `BaseSpec::template_args` 那个结构化位置而照旧解析成功, id 却谁也比不中。
    /// 「id 也代入」这条规矩一旦只写在一处, 那种半态就没地方藏。
    #[test]
    fn d425_init_id_is_substituted_where_the_ctor_is_rebuilt() {
        let src = include_str!("template.rs");
        for (what, needle, want) in [
            ("代入函数定义", concat!("fn substitute_init_", "id"), 1),
            ("Ctor 臂的代入点", concat!("substitute_init_id(&i.", "name"), 1),
            // 修前的形状: id 原样 clone —— 不许回来
            ("id 原样带过", concat!("name: i.name.", "clone()"), 0),
            ("基类子句的类名代入", concat!("substitute_class_param_", "spelling"), 3),
        ] {
            let hits = src.matches(needle).count();
            assert_eq!(
                hits, want,
                "D425: {what} 必须恰好 {want} 份, 实际 `{needle}` 出现 {hits} 次"
            );
        }
    }

    /// D276: 类型**身份键**必须编进所指类型的 cv —— D87 把 `to_cv` 加进类型模型后,
    /// `type_key` 一直用 `Pointer { to: t, .. }` 把它丢掉, 于是 `const S *` 与 `S *`
    /// 得到同一个键、同一枚实例 (实测取值层面 dcc 给 2 而 g++ 给 1)。
    /// 断言写成「无限定的键逐字不变」+「带限定的各得一个不同键」, 这样这条改动
    /// 只影响带 cv 的实参, 既有实例名一个都不动。
    #[test]
    fn d276_type_key_encodes_pointee_cv() {
        use crate::cpp::mangle::{CvBits, MangleType};
        let ptr = |cv: CvBits, to: MangleType| MangleType::Pointer {
            to_cv: cv,
            to: Box::new(to),
        };
        assert_eq!(
            type_key(&ptr(CvBits::NONE, MangleType::Int)),
            "p_int",
            "无限定必须与改动前逐字一致"
        );
        assert_eq!(type_key(&ptr(CvBits::CONST, MangleType::Int)), "p_c_int");
        assert_eq!(
            type_key(&ptr(CvBits::VOLATILE, MangleType::Int)),
            "p_v_int",
            "volatile 与 const 不能塔成同一个键 (/tmp/d275/p3.cpp 的原形状)"
        );
        assert_eq!(
            type_key(&ptr(
                CvBits {
                    is_const: true,
                    is_volatile: true
                },
                MangleType::Int
            )),
            "p_cv_int"
        );
        assert_eq!(type_key(&ptr(CvBits::CONST, MangleType::Class("base_t".into()))), "p_c_base_t");
        assert_eq!(
            type_key(&MangleType::Reference {
                to_cv: CvBits::CONST,
                to: Box::new(MangleType::Int)
            }),
            "r_c_int",
            "引用同一条规则"
        );
        assert_ne!(
            type_key(&ptr(CvBits::CONST, MangleType::Int)),
            type_key(&ptr(CvBits::NONE, MangleType::Int)),
            "[temp.arg.type]: `const int *` 与 `int *` 是两个不同的类型模板实参"
        );
    }

    use super::*;

    fn t(name: &str, args: &[MangleType]) -> MangleType {
        MangleType::Template {
            name: name.to_string(),
            args: args.to_vec(),
        }
    }

    /// D268: 实例身份 = (声明命名空间链 + 模板名, 规范实参), 与使用点书写无关。
    ///
    /// 这一条把归一的两个方向都在**注册表层**钉死 (端到端的两枚 `d268_*` 用例见
    /// `native.rs`): 归一的输入是声明侧记录, 不是使用点那条串。
    /// 关键现场是「主模板**只有前置声明**」—— parser 把它编成自指 `Typedef` 占位
    /// (D101), 从不进 `templates`, 所以旧版 `canonical_name` 短名通道拿不到任何前缀,
    /// `int_traits<int>` 与 `wi::int_traits<int>` 各成一枚实体 (`gcc/wide-int.h:427`
    /// 正是这一形, 实测 generator 18/34 TU 首错 `base class '…' not found`)。
    /// 前缀集合的来源见 [`TemplateRegistry::declared_prefixes_of`]。
    #[test]
    fn d268_canonical_name_is_the_declaration_identity() {
        // 方向一: 裸名与限定名归一到同一条声明身份 (主模板只有前置声明)。
        let mut reg = TemplateRegistry::default();
        reg.fwd_class_templates
            .entry("int_traits".to_string())
            .or_default()
            .note("wi", 1, 1, Vec::new(), Vec::new(), Vec::new());
        assert_eq!(reg.canonical_name("int_traits"), "wi::int_traits");
        assert_eq!(reg.canonical_name("wi::int_traits"), "wi::int_traits");
        // 实例名同源于此: 基类子句那一路 (`declared_instance_name`) 与引用点那一路
        // 必须一字不差, 否则派生实例的基类名指向一枚从未发射的类。
        let args = [MangleType::Int];
        assert_eq!(
            reg.declared_instance_name("int_traits", &args),
            reg.declared_instance_name("wi::int_traits", &args)
        );
        assert_eq!(
            reg.declared_instance_name("int_traits", &args),
            "__dcc_template_wi_int_traits_int"
        );

        // 方向二: 同名模板分属两个命名空间时**绝不合并** ([basic.link]/4)。
        // 前缀集合此时有两票, 裸名使用点本身就不明确, 维持原样 (不猜);
        // 两条限定名各自仍是独立身份, 实例名也各带自己的命名空间段。
        let mut two = TemplateRegistry::default();
        for ns in ["a", "b"] {
            two.fwd_class_templates
                .entry("it".to_string())
                .or_default()
                .note(ns, 1, 1, Vec::new(), Vec::new(), Vec::new());
        }
        assert_eq!(two.canonical_name("it"), "it", "歧义时不得挑任何一个命名空间");
        assert_eq!(two.canonical_name("a::it"), "a::it");
        assert_eq!(two.canonical_name("b::it"), "b::it");
        assert_ne!(
            two.declared_instance_name("a::it", &args),
            two.declared_instance_name("b::it", &args),
            "两个命名空间的同名特化必须是两个类型实体"
        );

        // 全局声明 (唯一前缀是空串) 不被凭空加前缀: 归一只补「声明侧确有命名空间」的情况。
        let mut glob = TemplateRegistry::default();
        glob.fwd_class_templates
            .entry("box".to_string())
            .or_default()
            .note("", 1, 1, Vec::new(), Vec::new(), Vec::new());
        assert_eq!(glob.canonical_name("box"), "box");
    }

    #[test]
    fn indexed_registration_preserves_candidate_order_after_replacement() {
        let src = "\
            template<class T> void f(T) {}\n\
            template<class T> void middle(T) {}\n\
            template<class T> void f(T*) {}\n\
            template<class T> void last(T) {}\n\
            template<class T> void middle(T) {}\n\
            template<class T> void f(T) {}\n";
        let mut parser = crate::cpp::parser::CppParser::new(src.as_bytes(), "unit.cpp");
        let decls = parser.parse_top_level().expect("index fixture must parse");
        let mut reg = TemplateRegistry::default();
        for d in &decls {
            let CppDecl::Template {
                params,
                decl,
                requires,
                ..
            } = d
            else {
                continue;
            };
            reg.register_with_prefix("ns", params, requires, decl)
                .expect("function template must register");
        }

        assert_eq!(
            reg.templates
                .iter()
                .map(|t| t.name.as_str())
                .collect::<Vec<_>>(),
            ["ns::f", "ns::last", "ns::middle", "ns::f"],
            "重复项先删后追加，不能让 swap_remove 打乱其余候选"
        );
        assert_eq!(
            reg.candidates_named("f")
                .iter()
                .map(|(i, _)| *i)
                .collect::<Vec<_>>(),
            [0, 3]
        );
        assert!(std::ptr::eq(reg.find("f").unwrap(), &reg.templates[0]));
        assert_eq!(reg.canonical_name("f"), "ns::f");
        assert!(reg.has_template_named("f"));
        assert!(!reg.has_template_named("missing"));
        for (i, t) in reg.templates.iter().enumerate() {
            assert!(reg.template_indices(&t.name).contains(&i));
            assert!(reg.template_short_name_indices[short_name(&t.name)].contains(&i));
            assert_eq!(reg.template_fingerprint_indices[&t.fingerprint()], i);
        }
        for d in &decls {
            let CppDecl::Template {
                params,
                decl,
                requires,
                ..
            } = d
            else {
                continue;
            };
            assert!(reg.has_template_fingerprint_of("ns", params, requires, decl));
        }
    }

    #[test]
    fn substitute_functional_cast_preserves_value() {
        // `T(9)` with T=int → functional cast, 必须保留实参值 (Cast(Int, 9)), 不能归零.
        let e = CppExpr::Call(Box::new(CppExpr::Ident("T".to_string())), vec![CppExpr::IntLit(9)]);
        match substitute_expr(&e, &["T".to_string()], &[MangleType::Int]) {
            CppExpr::Cast(MangleType::Int, inner) => {
                assert!(matches!(*inner, CppExpr::IntLit(9)));
            },
            other => panic!("expected Cast(Int, 9), got {:?}", other),
        }
        // `T()` 空实参 → 值初始化 0.
        let e0 = CppExpr::Call(Box::new(CppExpr::Ident("T".to_string())), vec![]);
        assert!(matches!(
            substitute_expr(&e0, &["T".to_string()], &[MangleType::Int]),
            CppExpr::IntLit(0)
        ));
    }

    #[test]
    fn d442b_plain_class_base_chain_alias_resolves() {
        // `default_hash_traits<nofree_string_hash>::value_type` 形: 实例头段的基类
        // 是**普通类**, 它的 typedef 在 `member_typedefs`、它的基类在 `plain_classes`,
        // 两处都不是 `ClassDecl`。基类走查只认 `ClassDecl` 时链在第一跳就断,
        // sarif TU 报 `cannot resolve qualified type-id ...::value_type`。
        let mut reg = d208_reg(
            "struct base_with_vt { typedef int value_type; };\n\
             struct derived_plain : base_with_vt {};\n\
             template<typename T> struct holder : T {};\n",
        );
        let arg = MangleType::Class("derived_plain".to_string());
        reg.instantiate_class("holder", std::slice::from_ref(&arg))
            .expect("holder<derived_plain> 必须产得出实例");
        assert_eq!(
            reg.resolve_type_chain("holder", &[arg], &[TplSegment::new("value_type")]),
            Some(MangleType::Int),
            "普通类基类链上的继承 typedef 必须能被限定链解析"
        );
        // 头段本身就是普通类 (cgraph_edge_hasher::value_type 形) 也从同一个真源走。
        assert_eq!(
            reg.nested_type_name_through_registry("derived_plain::value_type"),
            Some(MangleType::Int),
            "普通类头段的限定链必须能解析继承 typedef"
        );
    }

    #[test]
    fn substitute_class_template_alias_keeps_every_ctor_arg() {
        // `typedef coord<canvas> coord_t; set(coord_t(x, y), e)` 实例化时, coord_t
        // 被折成 Template 绑定。这是**临时量构造**, 两枚实参一个都不能丢 —— 旧实现
        // 落进标量那格发 Cast(Template, x)、把 y 吞掉, sema 拿单枚 int 去选 coord 的
        // 拷贝构造, 报 `invalid initialization of reference ... from 'int'`(canvas TU)。
        let e = CppExpr::Call(
            Box::new(CppExpr::Ident("coord_t".to_string())),
            vec![
                CppExpr::Ident("x".to_string()),
                CppExpr::Ident("y".to_string()),
            ],
        );
        let tpl = MangleType::Template {
            name: "coord".to_string(),
            args: vec![MangleType::Class("canvas".to_string())],
        };
        match substitute_expr(&e, &["coord_t".to_string()], &[tpl]) {
            CppExpr::Call(callee, args) => {
                assert!(
                    matches!(callee.as_ref(), CppExpr::TemplateIdent { name, .. } if name == "coord"),
                    "类模板别名构造应走 TemplateIdent, 实际 {:?}",
                    callee
                );
                assert_eq!(args.len(), 2, "两枚构造实参必须原样保留");
            },
            other => panic!("expected TemplateIdent call with 2 args, got {:?}", other),
        }
    }

    #[test]
    fn substitute_non_class_param_not_zeroed() {
        // 裸 Ident 参数名在绑定为非类类型 (如非类型模板参数) 时不得被替换成 0.
        let e = CppExpr::Ident("N".to_string());
        let r = substitute_expr(&e, &["N".to_string()], &[MangleType::Int]);
        assert!(matches!(&r, CppExpr::Ident(name) if name == "N"), "非类参数名被误替换: {:?}", r);
        // 绑定为类类型时, 裸 Ident 替换为实际类名.
        let rc = substitute_expr(
            &CppExpr::Ident("T".to_string()),
            &["T".to_string()],
            &[MangleType::Class("Foo".to_string())],
        );
        assert!(matches!(&rc, CppExpr::Ident(name) if name == "Foo"));
    }

    #[test]
    fn canonical_key_uniqueness() {
        // Section 7.1: template canonical key - type_key 必须为不同类型生成
        // 不同 key (缓存命中依据), 且对嵌套/模板类型保持结构.
        use MangleType as M;
        // 基础类型互异
        let mut keys = std::collections::HashSet::new();
        for ty in [
            M::Void,
            M::Int,
            M::Uint,
            M::Long,
            M::LongLong,
            M::Float,
            M::Double,
            M::Bool,
            M::Char,
        ] {
            assert!(keys.insert(type_key(&ty)), "dup key for {ty:?}");
        }
        // 指针 vs 引用不同
        let p = M::ptr(Box::new(M::Int));
        let r = M::lref(Box::new(M::Int));
        assert_ne!(type_key(&p), type_key(&r));
        // 嵌套模板 vector<vector<int>> 保持递归结构
        let inner = t("vector", &[M::Int]);
        let outer = t("vector", std::slice::from_ref(&inner));
        let flat = t("vector", &[M::Int]);
        assert_ne!(type_key(&outer), type_key(&flat));
        assert_eq!(type_key(&inner), "t_vector_int");
        // 非类型实参 key
        let n0 = M::NonType(0);
        let n1 = M::NonType(1);
        assert_ne!(type_key(&n0), type_key(&n1));
        assert_eq!(type_key(&n1), "n1");
    }

    /// D219: 单态化必须代入**限定名的首段**。
    /// 触发源是 GCC `machmode.h:375` 的
    /// `template<typename T> inline bool is_a (machine_mode m) { return T::includes_p (m); }`
    /// —— 留下裸 `T` 时 sema 报 `'T' not found in qualified name`, 是 D216/D217
    /// 连清两层之后的下一堵墙 (25/34 generator TU)。
    /// 反向半边同样钉住: 与形参不同名的段 (命名空间) 不许被动过。
    #[test]
    fn substitute_expr_rewrites_qualified_formal_segment() {
        // `CppExpr` 没有 PartialEq (节点太多, 结构比较会跟着每次加变体漂),
        // 与本文件既有测试一样用 Debug 文本比对 —— 断言的是**替换后的结构**。
        let params = vec!["T".to_string()];
        let args = vec![MangleType::Class("scalar_int_mode".to_string())];
        let e = CppExpr::QualifiedAccess(vec!["T".to_string()], "includes_p".to_string());
        assert_eq!(
            format!("{:?}", substitute_expr(&e, &params, &args)),
            format!(
                "{:?}",
                CppExpr::QualifiedAccess(
                    vec!["scalar_int_mode".to_string()],
                    "includes_p".to_string()
                )
            ),
            "限定名里与模板形参同名的段必须代入实参类名 ([temp.dep.type])"
        );
        // 命名空间段不与形参同名 → 逐字不变
        let ns =
            CppExpr::QualifiedAccess(vec!["std".to_string(), "move".to_string()], "x".to_string());
        assert_eq!(
            format!("{:?}", substitute_expr(&ns, &params, &args)),
            format!(
                "{:?}",
                CppExpr::QualifiedAccess(
                    vec!["std".to_string(), "move".to_string()],
                    "x".to_string()
                )
            )
        );
    }

    /// D299: 形参绑到的实参是 **template-id** 时, 限定名 `Traits::hash` 必须换成
    /// `TplStaticAccess` —— 源语法写 `Tpl<Args>::m` 时 parser 产的就是这枚节点,
    /// sema 的 D270 那条通道认它。
    ///
    /// 触发源 `gcc/hash-set.h:35-39,58`:
    /// ```cpp
    /// template<typename KeyId, typename Traits = default_hash_traits<KeyId> >
    /// class hash_set { bool add (const KeyId &k) { ... Traits::hash (k) ... } };
    /// ```
    /// 复现 `/tmp/d299/a8.cpp` (实参换成普通类名 `/tmp/d299/a7.cpp` 一直通过 ——
    /// 差别只在实参是不是 template-id), 修前 19 只 generator TU 的首错。
    #[test]
    fn substitute_expr_rewrites_qualified_segment_bound_to_a_template_id() {
        let params = vec!["KeyId".to_string(), "Traits".to_string()];
        let args = vec![MangleType::Int, t("dflt", &[MangleType::Int])];
        let e = CppExpr::QualifiedAccess(vec!["Traits".to_string()], "hash".to_string());
        assert_eq!(
            format!("{:?}", substitute_expr(&e, &params, &args)),
            format!(
                "{:?}",
                CppExpr::TplStaticAccess {
                    name: "dflt".to_string(),
                    args: vec![MangleType::Int],
                    tail: Vec::new(),
                    member: "hash".to_string(),
                }
            ),
            "template-id 实参必须保结构下发, 不许留下裸形参名"
        );
        // D616: **多段**限定名的同一形 (`Traits::Inner::x`) 自 D616 起也能保结构
        // 下发 —— 链尾进 `tail`, 不再是「无法表示就原样保留裸形参名」。
        let deep = CppExpr::QualifiedAccess(
            vec!["Traits".to_string(), "Inner".to_string()],
            "x".to_string(),
        );
        assert_eq!(
            format!("{:?}", substitute_expr(&deep, &params, &args)),
            format!(
                "{:?}",
                CppExpr::TplStaticAccess {
                    name: "dflt".to_string(),
                    args: vec![MangleType::Int],
                    tail: vec![TplSegment::new("Inner")],
                    member: "x".to_string(),
                }
            ),
            "多段链的头段是 template-id 时必须整条保结构 (D616)"
        );
    }

    #[test]
    fn substitute_type_basic() {
        let params = ["T".to_string(), "U".to_string()];
        let args = [MangleType::Int, MangleType::Class("MyClass".to_string())];
        assert_eq!(
            substitute_type(&MangleType::Class("T".to_string()), &params, &args),
            MangleType::Int
        );
        assert_eq!(
            substitute_type(&MangleType::Class("U".to_string()), &params, &args),
            MangleType::Class("MyClass".to_string())
        );
        // 非形参保留
        assert_eq!(
            substitute_type(&MangleType::Class("X".to_string()), &params, &args),
            MangleType::Class("X".to_string())
        );
        // 指针递归
        assert_eq!(
            substitute_type(
                &MangleType::ptr(Box::new(MangleType::Class("T".to_string()))),
                &params,
                &args
            ),
            MangleType::ptr(Box::new(MangleType::Int))
        );
        // 模板嵌套: vector<T>
        assert_eq!(
            substitute_type(&t("vector", &[MangleType::Class("T".to_string())]), &params, &args),
            t("vector", &[MangleType::Int])
        );
    }

    #[test]
    fn substitute_qualified_name_head_is_template_param() {
        // D114: 限定名 `Descriptor::value_type` 的**首段**是形参时必须代入。原实现
        // 只把整串名字与形参比对 (`"Descriptor::value_type" != "Descriptor"`),
        // 这类间接依赖名在实例化后依旧顶着形参名 -> 成员别名链折不到具体类型,
        // GCC `hash-table.h:376` 的实例因此永远解不出 `value_type`。
        let params = ["Descriptor".to_string()];
        let qt = MangleType::Class("Descriptor::value_type".to_string());
        // 形参 -> 另一个类: 得到具体的限定名 `C::rest`
        let args = [MangleType::Class("traits_int".to_string())];
        assert_eq!(
            substitute_type(&qt, &params, &args),
            MangleType::Class("traits_int::value_type".to_string())
        );
        // 形参 -> 类模板实参: 走既有的 `TplMember` 表示 (由 `lower` 查 `inst_typedefs`
        // 展开), 不能拼出一个名为 `vector<int>::value_type` 的假类名。
        let args_tpl = [MangleType::Template {
            name: "vector".to_string(),
            args: vec![MangleType::Int],
        }];
        assert_eq!(
            substitute_type(&qt, &params, &args_tpl),
            MangleType::tpl_member(
                "vector",
                vec![MangleType::Int],
                crate::cpp::mangle::TplSegment::new("value_type"),
            )
        );
        // 首段**不是**形参 (namespace 限定) 时不得动它。
        let q_ns = MangleType::Class("std::string".to_string());
        assert_eq!(substitute_type(&q_ns, &params, &args), q_ns);
        // 形参绑到非类 (如 `int`) 时 `int::value_type` 本就不是合法 C++, 原样保留。
        assert_eq!(
            substitute_type(&qt, &params, &[MangleType::Int]),
            qt,
            "非类目标不得拼接出 `int::value_type`"
        );
        // 名字本身仍是个完整形参名时走原有整串比对分支 (未被本改动抢走)。
        assert_eq!(
            substitute_type(&MangleType::Class("Descriptor".to_string()), &params, &args),
            MangleType::Class("traits_int".to_string())
        );
    }

    #[test]
    fn fold_bare_nttp_name_resolves_unique_class_const() {
        // [temp.arg.nontype]: 裸名作非类型模板实参 (`vec<int, CAP>` 的 `CAP`) 只有在
        // 该名既非类型/模板/别名、又唯一命中某普通类 static const 时才折成 NonType。
        let mut reg = TemplateRegistry::default();
        reg.plain_classes.insert(
            "holder".to_string(),
            PlainClassInfo {
                consts: vec![("CAP".to_string(), 8)],
                bases: vec![],
                member_names: vec![],
                conv_targets: vec![],
                ..Default::default()
            },
        );
        // `CAP` 不是类型键, 唯一命中常量 → 折成 NonType(8)。
        assert_eq!(
            reg.fold_args(&[MangleType::Int, MangleType::Class("CAP".to_string())]),
            vec![MangleType::Int, MangleType::NonType(8)]
        );
        // 同名又是一个已登记的类 (`location_range`) → 是合法类型实参, 绝不折叠。
        reg.plain_classes.insert(
            "location_range".to_string(),
            PlainClassInfo {
                consts: vec![("SPAN".to_string(), 3)],
                bases: vec![],
                member_names: vec![],
                conv_targets: vec![],
                ..Default::default()
            },
        );
        assert_eq!(
            reg.fold_args(&[MangleType::Class("location_range".to_string())]),
            vec![MangleType::Class("location_range".to_string())]
        );
    }

    #[test]
    fn fold_bare_nttp_name_ambiguous_name_not_folded() {
        // 两个不同类都有同名常量 → 无法定夺, 保持 `Class(name)` (不新增错误, 也不误折)。
        let mut reg = TemplateRegistry::default();
        reg.plain_classes.insert(
            "A".to_string(),
            PlainClassInfo {
                consts: vec![("SHARED".to_string(), 1)],
                bases: vec![],
                member_names: vec![],
                conv_targets: vec![],
                ..Default::default()
            },
        );
        reg.plain_classes.insert(
            "B".to_string(),
            PlainClassInfo {
                consts: vec![("SHARED".to_string(), 2)],
                bases: vec![],
                member_names: vec![],
                conv_targets: vec![],
                ..Default::default()
            },
        );
        assert_eq!(
            reg.fold_args(&[MangleType::Class("SHARED".to_string())]),
            vec![MangleType::Class("SHARED".to_string())]
        );
    }

    #[test]
    fn substitute_resolves_dependent_array_bound() {
        // D16: `template<typename T,int N> struct vec { T items[N]; }` 实例化 `vec<int,8>`
        // 时, 依赖边界 `ArrayDyn(Class("T"), Dep("N"))` 应折回定长 `Array(Int, 8)`。
        let params = vec!["T".to_string(), "N".to_string()];
        let args = vec![MangleType::Int, MangleType::NonType(8)];
        let ty = MangleType::ArrayDyn(
            Box::new(MangleType::Class("T".to_string())),
            ArrayBound::Dep("N".into()),
        );
        assert_eq!(
            substitute_type(&ty, &params, &args),
            MangleType::Array(Box::new(MangleType::Int), 8)
        );
    }

    #[test]
    fn substitute_keeps_array_dyn_when_bound_unresolved() {
        // 边界形参未绑到 `NonType` (仍为符号 / 未实例化) 时, 保留 `ArrayDyn`,
        // 只代入元素类型 —— 不把未知尺寸骗成 0。
        let params = vec!["T".to_string(), "N".to_string()];
        let args = vec![MangleType::Double, MangleType::Class("M".to_string())];
        let ty = MangleType::ArrayDyn(
            Box::new(MangleType::Class("T".to_string())),
            ArrayBound::Dep("N".into()),
        );
        assert_eq!(
            substitute_type(&ty, &params, &args),
            MangleType::ArrayDyn(Box::new(MangleType::Double), ArrayBound::Dep("N".into()))
        );
    }

    #[test]
    fn array_bound_deferred_is_not_a_dependent_name_and_keeps_its_own_key() {
        // [dcl.array]/5 的 Deferred 边界 (parser 折不动的显式边界) 不参与形参名代入:
        // 即使边界原文里出现的名字恰好是模板形参名, 也不能被 `NonType` 代走。
        let params = vec!["T".to_string(), "N".to_string()];
        let args = vec![MangleType::Int, MangleType::NonType(8)];
        let deferred = MangleType::ArrayDyn(
            Box::new(MangleType::Int),
            ArrayBound::Deferred(std::rc::Rc::new(DeferredArrayBound {
                text: "N".to_string(),
                expr: crate::cpp::parser::CppExpr::Ident("N".to_string()),
            })),
        );
        assert_eq!(
            substitute_type(&deferred, &params, &args),
            deferred,
            "Deferred 边界必须原样保留, 不能塌成依赖边界的代入"
        );
        // 类型键注入性: 两个不同的显式边界不得撞同一个 key。
        let key_of = |text: &str| {
            type_key(&MangleType::ArrayDyn(
                Box::new(MangleType::Int),
                ArrayBound::Deferred(std::rc::Rc::new(DeferredArrayBound {
                    text: text.to_string(),
                    expr: crate::cpp::parser::CppExpr::Ident(text.to_string()),
                })),
            ))
        };
        assert_ne!(key_of("S::K"), key_of("traits<int>::s + 2"));
        // 依赖边界 `Dep("N")` 与写了 `N` 的显式边界也不互认 (判别式进入 key):
        // 前者要等单态化代实参, 后者当场就得是常量, 语义不同就不许共用实例 key。
        assert_ne!(
            type_key(&MangleType::ArrayDyn(Box::new(MangleType::Int), ArrayBound::Dep("N".into()))),
            key_of("N")
        );
        // `Dep` 的 key **与本轮改动前逐字节相同** (既有实例名/偏特化 pattern 不受影响)。
        assert_eq!(
            type_key(&MangleType::ArrayDyn(Box::new(MangleType::Int), ArrayBound::Dep("N".into()))),
            "arrdyn_N_int"
        );
    }

    /// D309 [dcl.array]/5 + [temp.dep.constexpr]: 上面那条护栏管的是**判别式** (写了
    /// `N` 的显式边界不许被当成依赖边界折成定长), 这一条管的是**表达式内部**:
    /// `Deferred` 边界里同样可能写着模板形参 —— `gcc/vec.h:1387` 的块作用域类
    /// `struct U { char data[sizeof (T)]; };`。不把 `T` 代进去, 每一个实例都带着
    /// `sizeof (T)` 去排版, sema 唯一的折叠入口没有值可折, 只能如实硬错
    /// (`array bound 'sizeof (T)' is not an integer constant expression`, 实测 13 只
    /// generator TU 榜首的下一环)。
    ///
    /// 两条断言各钉一面: 代入**必须发生**在 `expr` 上; 而 `text` 必须仍是**源码原文**
    /// (该字段的定义就是「parser 从 `[` 与 `]` 之间精确切出的原文」, 诊断与类型键都
    /// 引用它), 并且判别式仍是 `Deferred` —— 不许顺手折成定长 `Array`。
    #[test]
    fn d309_deferred_array_bound_substitutes_inside_its_expression() {
        let params = vec!["T".to_string()];
        let args = vec![MangleType::Int];
        let ty = MangleType::ArrayDyn(
            Box::new(MangleType::Char),
            ArrayBound::Deferred(std::rc::Rc::new(DeferredArrayBound {
                text: "sizeof (T)".to_string(),
                expr: crate::cpp::parser::CppExpr::Sizeof(crate::cpp::parser::SizeofArg::Type(
                    MangleType::Class("T".to_string()),
                )),
            })),
        );
        let out = substitute_type(&ty, &params, &args);
        let MangleType::ArrayDyn(_, ArrayBound::Deferred(b)) = &out else {
            panic!("显式边界的判别式必须保持 Deferred (不许折成定长), 实得: {out:?}");
        };
        assert_eq!(b.text, "sizeof (T)", "text 必须保持源码原文");
        assert!(
            matches!(
                &b.expr,
                crate::cpp::parser::CppExpr::Sizeof(crate::cpp::parser::SizeofArg::Type(
                    MangleType::Int
                ))
            ),
            "`sizeof (T)` 的形参必须代进边界表达式, 实得: {:?}",
            b.expr
        );
    }

    #[test]
    fn instantiate_class_renames_members() {
        let mut reg = TemplateRegistry::default();
        // template <class T> struct Box { T payload; Box(T v) : payload(v) {} };
        let inner = CppDecl::Class(ClassDecl {
            name: "Box".to_string(),
            align: Vec::new(),
            is_struct: true,
            is_union: false,
            bases: vec![],
            member_access: vec![],
            members: vec![
                CppDecl::MemberVar {
                    ty: MangleType::Class("T".to_string()),
                    name: "payload".to_string(),
                    align: Vec::new(),
                    is_mutable: false,
                    is_volatile: false,
                    is_const: false,
                    is_static: false,
                    init: None,
                    bit_width: None,
                },
                CppDecl::Ctor {
                    is_ctor_template: false,
                    is_defaulted: false,
                    is_inline: false,
                    class: "Box".to_string(),
                    params: vec![("v".to_string(), MangleType::Class("T".to_string()))],
                    param_defaults: Vec::new(),
                    inits: vec![crate::cpp::parser::CppCtorInit::direct(
                        "payload",
                        vec![CppExpr::Ident("v".to_string())],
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
        });
        reg.register(
            &TemplateArgs {
                fn_param_defaults: Vec::new(),
                params: vec![crate::cpp::parser::TemplateParam {
                    template_params: None,
                    name: "T".to_string(),
                    default: None,
                    non_type: None,
                    is_pack: false,
                }],
            },
            &None,
            &inner,
        );
        let inst = reg
            .instantiate_class("Box", &[MangleType::Int])
            .expect("instantiate");
        match inst {
            CppDecl::Class(c) => {
                assert_eq!(c.name, "__dcc_template_Box_int");
                assert_eq!(c.members.len(), 2);
                match &c.members[0] {
                    CppDecl::MemberVar { ty, name, .. } => {
                        assert_eq!(*ty, MangleType::Int);
                        assert_eq!(name, "payload");
                    },
                    _ => panic!("member 0 not MemberVar"),
                }
                match &c.members[1] {
                    CppDecl::Ctor { class, params, .. } => {
                        assert_eq!(class, "__dcc_template_Box_int");
                        assert_eq!(params[0].1, MangleType::Int);
                    },
                    _ => panic!("member 1 not Ctor"),
                }
            },
            _ => panic!("not class"),
        }
        // 缓存: 再次实例化返回相同结果
        let inst2 = reg
            .instantiate_class("Box", &[MangleType::Int])
            .expect("cached");
        match inst2 {
            CppDecl::Class(c) => assert_eq!(c.name, "__dcc_template_Box_int"),
            _ => panic!("not class"),
        }
    }

    #[test]
    fn deduce_args_from_call() {
        let mut reg = TemplateRegistry::default();
        // template <typename T, typename U> T sfinae_first(T a, U b) { return a; }
        let inner = CppDecl::FreeFn {
            is_inline: false,
            is_static: false,
            ret: MangleType::Class("T".to_string()),
            name: "sfinae_first".to_string(),
            params: vec![
                ("a".to_string(), MangleType::Class("T".to_string())),
                ("b".to_string(), MangleType::Class("U".to_string())),
            ],
            param_defaults: Vec::new(),
            body: CppBody {
                stmts: vec![CppStmt::Return(Some(CppExpr::Ident("a".to_string())))],
                is_decl: false,
            },
            is_noexcept: false,
            trailing_ret_type: None,
            is_const: false,
            is_volatile: false,
            alias_name: None,
            is_weak: false,
        };
        let targs = TemplateArgs {
            fn_param_defaults: Vec::new(),
            params: vec![
                crate::cpp::parser::TemplateParam {
                    template_params: None,
                    name: "T".to_string(),
                    default: None,
                    non_type: None,
                    is_pack: false,
                },
                crate::cpp::parser::TemplateParam {
                    template_params: None,
                    name: "U".to_string(),
                    default: None,
                    non_type: None,
                    is_pack: false,
                },
            ],
        };
        reg.register(&targs, &None, &inner);
        let td = reg.find("sfinae_first").unwrap();
        let args = reg
            .deduce_args(td, &[MangleType::Long, MangleType::Double])
            .expect("deduce");
        assert_eq!(args.len(), 2);
        assert_eq!(args[0], MangleType::Long);
        assert_eq!(args[1], MangleType::Double);
    }

    #[test]
    fn deduce_args_default_only() {
        let mut reg = TemplateRegistry::default();
        // template <typename T = int> int sfinae_default_arg() { return 42; }
        let inner = CppDecl::FreeFn {
            is_inline: false,
            is_static: false,
            ret: MangleType::Int,
            name: "sfinae_default_arg".to_string(),
            params: vec![],
            param_defaults: Vec::new(),
            body: CppBody {
                stmts: vec![CppStmt::Return(Some(CppExpr::IntLit(42)))],
                is_decl: false,
            },
            is_noexcept: false,
            trailing_ret_type: None,
            is_const: false,
            is_volatile: false,
            alias_name: None,
            is_weak: false,
        };
        let targs = TemplateArgs {
            fn_param_defaults: Vec::new(),
            params: vec![crate::cpp::parser::TemplateParam {
                template_params: None,
                name: "T".to_string(),
                default: Some(MangleType::Int),
                non_type: None,
                is_pack: false,
            }],
        };
        reg.register(&targs, &None, &inner);
        let td = reg.find("sfinae_default_arg").unwrap();
        let args = reg.deduce_args(td, &[]).expect("default args");
        assert_eq!(args, vec![MangleType::Int]);
    }

    #[test]
    fn requires_constraint_filters() {
        let mut reg = TemplateRegistry::default();
        // template <typename T> requires sizeof(T) <= 4 T pick(T x) { return x; }
        let inner = CppDecl::FreeFn {
            is_inline: false,
            is_static: false,
            ret: MangleType::Class("T".to_string()),
            name: "pick".to_string(),
            params: vec![("x".to_string(), MangleType::Class("T".to_string()))],
            param_defaults: Vec::new(),
            body: CppBody {
                stmts: vec![CppStmt::Return(Some(CppExpr::Ident("x".to_string())))],
                is_decl: false,
            },
            is_noexcept: false,
            trailing_ret_type: None,
            is_const: false,
            is_volatile: false,
            alias_name: None,
            is_weak: false,
        };
        let targs = TemplateArgs {
            fn_param_defaults: Vec::new(),
            params: vec![crate::cpp::parser::TemplateParam {
                template_params: None,
                name: "T".to_string(),
                default: None,
                non_type: None,
                is_pack: false,
            }],
        };
        reg.register(&targs, &Some("sizeof(T) <= 4".to_string()), &inner);
        // int 满足 sizeof(int) <= 4
        assert!(reg.instantiate_fn("pick", &[MangleType::Int]).is_some());
        // long long 不满足 → SFINAE 跳过
        assert!(reg
            .instantiate_fn("pick", &[MangleType::LongLong])
            .is_none());
    }

    #[test]
    fn partial_spec_pick() {
        let mut reg = TemplateRegistry::default();
        reg.partials.push(PartialSpecEntry {
            name: "Foo".to_string(),
            param_names: vec!["T".to_string()],
            pattern_text: "T*".to_string(),
            patterns: None,
            scope_prefix: String::new(),
            decl: CppDecl::Class(ClassDecl {
                name: "Foo".to_string(),
                align: Vec::new(),
                is_struct: true,
                is_union: false,
                bases: vec![],
                member_access: vec![],
                members: vec![],
            }),
        });
        // int* 匹配 T*
        let picked = reg.pick_partial("Foo", &[MangleType::ptr(Box::new(MangleType::Int))]);
        assert!(picked.is_some());
        // int 不匹配
        assert!(reg.pick_partial("Foo", &[MangleType::Int]).is_none());
    }

    /// 指针偏特化的形参必须绑定到**被指对象**, 而不是整个指针类型.
    /// 回归: `iterator_traits<T*>` 的 `typedef T value_type` 对 `int*`
    /// 曾错误地得到 `int*` (尺寸 8), 半个 STL 迭代器 traits 因此失效.
    #[test]
    fn partial_spec_pointer_binds_pointee_not_pointer() {
        let mut reg = TemplateRegistry::default();
        reg.partials.push(PartialSpecEntry {
            name: "traits".to_string(),
            param_names: vec!["T".to_string()],
            pattern_text: "T*".to_string(),
            patterns: None,
            scope_prefix: String::new(),
            decl: CppDecl::Class(ClassDecl {
                name: "traits".to_string(),
                align: Vec::new(),
                is_struct: true,
                is_union: false,
                bases: vec![],
                member_access: vec![],
                members: vec![CppDecl::Typedef {
                    target: MangleType::Class("T".to_string()),
                    name: "value_type".to_string(),
                    body_cv: crate::cpp::mangle::CvBits::NONE,
                }],
            }),
        });
        let p = |t: MangleType| MangleType::ptr(Box::new(t));
        for (arg, expect) in [
            (p(MangleType::Int), MangleType::Int),
            (p(MangleType::Char), MangleType::Char),
            (p(p(MangleType::Int)), p(MangleType::Int)),
        ] {
            let (_, names, bound) = reg.pick_partial("traits", &[arg]).expect("T* 应匹配");
            assert_eq!(names, vec!["T".to_string()]);
            assert_eq!(bound, vec![expect], "形参 T 的绑定应是被指对象本身");
        }
        // 非指针实参不匹配 `T*`
        assert!(reg.pick_partial("traits", &[MangleType::Int]).is_none());
    }

    /// D113 facet1 (单一真源): 特化匹配 / 缓存 key 计算**之前**先补齐默认模板实参。
    ///
    /// 未补齐时短实参表 `vec<int>` 元数 (1) 不等于偏特 pattern 段数 (3) → 偏特永不
    /// 匹配 → 退化主模板实例化 (丢偏特成员别名 `pop_ret_type`) → 主模板 resolve_args
    /// 补齐后的完整 key 抢先入 inst_cache → 真实 GCC `vec.h` 一族报 `unknown class
    /// type: ...::pop_ret_type`。`fill_default_args_for_matching` 把使用点实参归一到
    /// 全元组, 令 `vec<int>` 与 `vec<int, va_heap, vl_ptr>` 走同一条匹配路径。
    #[test]
    fn d113_fill_default_args_for_matching() {
        let mut reg = TemplateRegistry::default();
        let params = vec![
            crate::cpp::parser::TemplateParam {
                name: "T".to_string(),
                default: None,
                non_type: None,
                is_pack: false,
                template_params: None,
            },
            crate::cpp::parser::TemplateParam {
                name: "A".to_string(),
                default: Some(MangleType::NonType(7)),
                non_type: Some(MangleType::Int),
                is_pack: false,
                template_params: None,
            },
            crate::cpp::parser::TemplateParam {
                name: "L".to_string(),
                default: Some(MangleType::Class("Foo".to_string())),
                non_type: None,
                is_pack: false,
                template_params: None,
            },
        ];
        let primary = CppDecl::Class(ClassDecl {
            name: "vec".to_string(),
            align: Vec::new(),
            is_struct: true,
            is_union: false,
            bases: vec![],
            member_access: vec![],
            members: vec![],
        });
        reg.register(
            &TemplateArgs {
                fn_param_defaults: vec![],
                params,
            },
            &None,
            &primary,
        );
        // 短实参 `vec<int>` 补齐到全三元组 <int, 7, Foo>
        assert_eq!(
            reg.fill_default_args_for_matching("vec", &[MangleType::Int]),
            vec![
                MangleType::Int,
                MangleType::NonType(7),
                MangleType::Class("Foo".to_string())
            ],
        );
        // 已是全元数: 原样返回 (绝不重复追加)
        let full = vec![
            MangleType::Int,
            MangleType::NonType(9),
            MangleType::Class("Bar".to_string()),
        ];
        assert_eq!(reg.fill_default_args_for_matching("vec", &full), full);
        // 未知模板名: 原样返回
        assert_eq!(
            reg.fill_default_args_for_matching("nope", &[MangleType::Int]),
            vec![MangleType::Int]
        );
    }

    /// D203: 省略的默认模板实参必须在**特化匹配 / 实例 key / 实例命名之前**补齐到
    /// 完整元数, 而且**嵌套位置** (`int_traits<wide_int_ref_storage<false>>`) 与顶层
    /// 位置必须同源 —— 真源是 `gcc/wide-int.h`: `:350` 声明
    /// `template <bool SE, bool HDP = true> class wide_int_ref_storage;`, `:353` 只用
    /// 一个实参 (`wide_int_ref_storage<false>`), 而 `:1106` 的偏特化按**两段**书写
    /// (`struct int_traits <wide_int_ref_storage <SE, HDP> >`)。元数不归一则段数不符 →
    /// 偏特化永不匹配 → 取值退到只有前置声明的主模板 (`:427`), 现场是同一缺陷的两条
    /// 不同报错: `base class '..._n0' not found` (generator 24/26) 与
    /// `undeclared tpl static access` (gcc-cp 全组)。
    ///
    /// 这里同时钉住**类型身份**那一半: 省略式与完整式必须是同一个实例名 —— 两个名字
    /// 就是两个类实体, 基类布局会各自算一遍 (比「编不过」更糟的静默错值)。
    #[test]
    fn d203_nested_elided_default_arity_is_normalized() {
        let mut reg = TemplateRegistry::default();
        let tp = |name: &str, default: Option<MangleType>, non_type: Option<MangleType>| {
            crate::cpp::parser::TemplateParam {
                name: name.to_string(),
                default,
                non_type,
                is_pack: false,
                template_params: None,
            }
        };
        // template <bool B, bool D = true> struct S { long x; };
        reg.register(
            &TemplateArgs {
                fn_param_defaults: vec![],
                params: vec![
                    tp("B", None, Some(MangleType::Bool)),
                    tp("D", Some(MangleType::NonType(1)), Some(MangleType::Bool)),
                ],
            },
            &None,
            &CppDecl::Class(ClassDecl {
                name: "S".to_string(),
                align: Vec::new(),
                is_struct: true,
                is_union: false,
                bases: vec![],
                member_access: vec![],
                members: vec![],
            }),
        );
        // template <typename T> struct tr;  (只有前置声明的主模板)
        reg.register(
            &TemplateArgs {
                fn_param_defaults: vec![],
                params: vec![tp("T", None, None)],
            },
            &None,
            &CppDecl::Class(ClassDecl {
                name: "tr".to_string(),
                align: Vec::new(),
                is_struct: true,
                is_union: false,
                bases: vec![],
                member_access: vec![],
                members: vec![],
            }),
        );
        // template <bool B, bool D> struct tr< S<B,D> > { static const int v = 7; };
        let spec = CppDecl::Class(ClassDecl {
            name: "tr".to_string(),
            align: Vec::new(),
            is_struct: true,
            is_union: false,
            bases: vec![],
            member_access: vec![],
            members: vec![CppDecl::MemberVar {
                ty: MangleType::Int,
                name: "v".to_string(),
                is_mutable: false,
                is_volatile: false,
                is_const: true,
                is_static: true,
                init: Some(CppExpr::IntLit(7)),
                bit_width: None,
                align: Vec::new(),
            }],
        });
        reg.register_partial(
            "tr".to_string(),
            &["B".to_string(), "D".to_string()],
            "S<B,D>".to_string(),
            &spec,
        );
        // 折叠这一道前置处理就必须把嵌套 template-id 补齐 (key/匹配/命名同源的前提)
        let elided = vec![MangleType::Template {
            name: "S".to_string(),
            args: vec![MangleType::NonType(0)],
        }];
        let written = vec![MangleType::Template {
            name: "S".to_string(),
            args: vec![MangleType::NonType(0), MangleType::NonType(1)],
        }];
        assert_eq!(reg.fold_args(&elided), written, "省略的默认实参必须在折叠时就补齐到完整元数");
        // 偏特化必须被选中 (两种书写同一份类体, 而不是退回只有前置声明的主模板)
        for args in [elided.as_slice(), written.as_slice()] {
            let inst = reg
                .instantiate_class("tr", args)
                .expect("tr<S<false> > 必须实例化");
            let CppDecl::Class(c) = &inst else {
                panic!("not class");
            };
            assert!(
                c.members
                    .iter()
                    .any(|m| matches!(m, CppDecl::MemberVar { name, .. } if name == "v")),
                "偏特化体 (v=7) 必须被选中, 实得成员 {:?}",
                c.members
            );
        }
        // 类型身份: 省略式与完整式是**同一个**实例名 (两个名字 = 两个类实体 = 布局各算一遍)
        let n_elided = reg
            .instantiate_class("tr", &elided)
            .and_then(|d| match d {
                CppDecl::Class(c) => Some(c.name.clone()),
                _ => None,
            })
            .expect("elided inst");
        let n_written = reg
            .instantiate_class("tr", &written)
            .and_then(|d| match d {
                CppDecl::Class(c) => Some(c.name.clone()),
                _ => None,
            })
            .expect("written inst");
        assert_eq!(n_elided, n_written, "同一个类只能有一个实体名");
    }

    /// D203: 默认实参**引用更早的形参** (`bool HDP = SE`, [temp.param]) 时代入的必须是
    /// 本次已定型的实参值, 不是形参名 —— 否则实例 key 里留下 `SE` 这个未代入的名字,
    /// 「写了默认」与「省略默认」既不是同一个特化也不是同一个类型。
    #[test]
    fn d203_default_referring_to_earlier_param_is_substituted() {
        let mut reg = TemplateRegistry::default();
        let tp = |name: &str, default: Option<MangleType>| crate::cpp::parser::TemplateParam {
            name: name.to_string(),
            default,
            non_type: Some(MangleType::Bool),
            is_pack: false,
            template_params: None,
        };
        // template <bool SE, bool HDP = SE> struct U;
        reg.register(
            &TemplateArgs {
                fn_param_defaults: vec![],
                params: vec![
                    tp("SE", None),
                    tp("HDP", Some(MangleType::Class("SE".to_string()))),
                ],
            },
            &None,
            &CppDecl::Class(ClassDecl {
                name: "U".to_string(),
                align: Vec::new(),
                is_struct: true,
                is_union: false,
                bases: vec![],
                member_access: vec![],
                members: vec![],
            }),
        );
        // U<true> -> <true, true>; U<false> -> <false, false> (值来自第一个实参, 不是名字)
        assert_eq!(
            reg.fill_default_args_for_matching("U", &[MangleType::NonType(1)]),
            vec![MangleType::NonType(1), MangleType::NonType(1)],
        );
        assert_eq!(
            reg.fill_default_args_for_matching("U", &[MangleType::NonType(0)]),
            vec![MangleType::NonType(0), MangleType::NonType(0)],
        );
    }

    /// D113 facet1 保守护栏: 含变参包形参的模板**不**按下标补默认 (会失准),
    /// 交回 `resolve_args` 的包感知路径 —— 原样返回。
    #[test]
    fn d113_fill_default_args_skips_variadic_template() {
        let mut reg = TemplateRegistry::default();
        let params = vec![
            crate::cpp::parser::TemplateParam {
                name: "T".to_string(),
                default: None,
                non_type: None,
                is_pack: false,
                template_params: None,
            },
            crate::cpp::parser::TemplateParam {
                name: "Rest".to_string(),
                default: None,
                non_type: None,
                is_pack: true,
                template_params: None,
            },
        ];
        let primary = CppDecl::Class(ClassDecl {
            name: "Pack".to_string(),
            align: Vec::new(),
            is_struct: true,
            is_union: false,
            bases: vec![],
            member_access: vec![],
            members: vec![],
        });
        reg.register(
            &TemplateArgs {
                fn_param_defaults: vec![],
                params,
            },
            &None,
            &primary,
        );
        assert_eq!(
            reg.fill_default_args_for_matching("Pack", &[MangleType::Int]),
            vec![MangleType::Int],
            "变参包模板不得按下标补默认"
        );
    }

    // ===== D208: 默认**非类型**实参折成常量身份后再参与偏特化匹配 =====
    //
    // 站点 (逐字形状): `gcc/poly-int.h:65`
    //   template<typename T, wi::precision_type = wi::int_traits<T>::precision_type>
    //   struct poly_coeff_traits;               // 主模板**只有前置声明**
    //   template<typename T> struct poly_coeff_traits<T, wi::FLEXIBLE_PRECISION> {…};
    // 夹具: /tmp/t28c.cpp (主模板带体) / /tmp/t28a.cpp (只有前置声明) / /tmp/t27h.cpp
    // (嵌套访问) —— 修前 g++ 7 而 dcc 静默 1 (取主模板) 或逐次不同的随机退出码。

    /// 从源码走**真实注册表构造** (`parser -> native::collect_templates`), 不手搓 AST:
    /// D208 的三条根因 (默认式折叠 / 模式文本 token 空白 / 只有前置声明的主模板元数)
    /// 全都是「书写 → 注册 → 匹配」这条链上的, 手搓 AST 的替身证不了书写态。
    fn d208_reg(src: &str) -> TemplateRegistry {
        let mut p = crate::cpp::parser::CppParser::new(src.as_bytes(), "unit.cpp");
        let decls = p.parse_top_level().expect("D208 夹具必须 parse 通过");
        crate::cpp::native::collect_templates(&decls)
    }

    #[test]
    fn is_standard_layout_predicate_survives_parsing_and_uses_layout_facts() {
        const SRC: &str = r#"
            template <bool B> struct bool_constant { static constexpr bool value = B; };
            template <typename T>
            struct is_standard_layout : bool_constant<__is_standard_layout(T)> {};
            struct Plain { int a; char b; };
            struct Derived : Plain { char c; };
            struct WithRef { int &r; };
            struct Virtual { virtual void f(); };
            struct Mixed { public: int a; private: int b; };
            union Union { int i; double d; };
            enum Color { Red };
            struct FieldBase { int i; };
            struct FieldChild : FieldBase {};
            struct R {};
            struct Q {};
            struct S : R {};
            struct T : Q {};
            struct Distinct : S, T {};
            struct RepeatedQ {};
            struct RS : RepeatedQ {};
            struct RT : RepeatedQ {};
            struct Repeated : RS, RT {};
            struct BitDerived : FieldBase { unsigned : 3; };
            namespace a { struct Shadow { int x; }; }
            namespace b { struct Shadow { int &x; }; }
            using IntAlias = int;
        "#;
        let mut p = crate::cpp::parser::CppParser::new(SRC.as_bytes(), "unit.cpp");
        let decls = p
            .parse_top_level()
            .expect("standard-layout fixture must parse");
        assert!(
            !decls.iter().any(|d| matches!(d, CppDecl::Opaque(_))),
            "the trait definition must not be recovered as Opaque: {decls:#?}"
        );
        let trait_class = decls.iter().find_map(|d| match d {
            CppDecl::Template { decl, .. }
                if matches!(&**decl, CppDecl::Class(c) if c.name == "is_standard_layout") =>
            {
                match &**decl {
                    CppDecl::Class(c) => Some(c),
                    _ => None,
                }
            },
            _ => None,
        });
        let trait_class = trait_class.expect("is_standard_layout template definition");
        assert_eq!(
            trait_class.bases[0].template_args.as_deref(),
            Some(
                &[MangleType::NtExpr(
                    NtOp::IsStandardLayout,
                    vec![MangleType::Class("T".into())],
                )][..]
            ),
            "the dependent builtin must remain a structured non-type expression"
        );

        let reg = crate::cpp::native::collect_templates(&decls);
        let fold = |ty: MangleType| reg.fold_args(&[ty]).pop().unwrap();
        let check = |ty: MangleType, want: i64| {
            assert_eq!(fold(ty.clone()), MangleType::NonType(want), "type: {ty:?}");
        };
        let class = |name: &str| MangleType::Class(name.to_string());
        let predicate = |ty: MangleType| MangleType::NtExpr(NtOp::IsStandardLayout, vec![ty]);
        check(predicate(MangleType::Int), 1);
        check(
            predicate(MangleType::Pointer {
                to_cv: crate::cpp::mangle::CvBits::NONE,
                to: Box::new(class("Derived")),
            }),
            1,
        );
        check(
            predicate(MangleType::MemberPointer {
                class: Box::new(class("Plain")),
                pointee: Box::new(MangleType::Int),
                fn_cv: crate::cpp::mangle::CvBits::NONE,
            }),
            1,
        );
        check(predicate(MangleType::lref(Box::new(MangleType::Int))), 0);
        check(predicate(MangleType::rref(Box::new(MangleType::Int))), 0);
        check(predicate(MangleType::Array(Box::new(MangleType::Int), 3)), 1);
        check(
            predicate(MangleType::ArrayDyn(
                Box::new(MangleType::Int),
                crate::cpp::mangle::ArrayBound::Unknown,
            )),
            1,
        );
        check(
            predicate(MangleType::Function {
                ret: Box::new(MangleType::Int),
                params: vec![],
            }),
            0,
        );
        check(predicate(class("Color")), 1);
        check(predicate(class("Plain")), 1);
        check(predicate(class("Derived")), 0);
        check(predicate(class("WithRef")), 0);
        check(predicate(class("Virtual")), 0);
        check(predicate(class("Mixed")), 0);
        check(predicate(class("Union")), 1);
        check(predicate(class("FieldChild")), 1);
        check(predicate(class("Distinct")), 1);
        check(predicate(class("Repeated")), 0);
        check(predicate(class("BitDerived")), 0);
        check(predicate(class("IntAlias")), 1);
        check(predicate(class("a::Shadow")), 1);
        check(predicate(class("b::Shadow")), 0);
        for unknown in [class("Missing"), class("Shadow")] {
            assert_eq!(
                fold(predicate(unknown.clone())),
                predicate(unknown),
                "unknown or ambiguous types must stay unresolved"
            );
        }

        for (name, want) in [("Plain", 1), ("Derived", 0), ("Union", 1)] {
            let value = MangleType::tpl_member(
                "is_standard_layout",
                vec![class(name)],
                TplSegment::new("value"),
            );
            assert_eq!(reg.fold_constant(&value), MangleType::NonType(want));
        }
    }

    #[test]
    fn is_standard_layout_template_argument_uses_instantiated_class_body() {
        let mut reg = d208_reg(
            "template <typename T> struct box { T value; };\n\
             struct Plain { int a; };\n\
             struct Derived : Plain { char c; };\n",
        );
        reg.instantiate_class("box", &[MangleType::Class("Plain".into())])
            .expect("instantiate box<Plain>");
        let predicate = MangleType::NtExpr(
            NtOp::IsStandardLayout,
            vec![MangleType::Template {
                name: "box".into(),
                args: vec![MangleType::Class("Plain".into())],
            }],
        );
        assert_eq!(reg.fold_args(&[predicate]), vec![MangleType::NonType(1)]);
    }

    fn returned_int(decl: &CppDecl) -> Option<i64> {
        let CppDecl::FreeFn { body, .. } = decl else {
            return None;
        };
        match body.stmts.first()? {
            CppStmt::Return(Some(CppExpr::IntLit(value))) => Some(*value),
            _ => None,
        }
    }

    #[test]
    fn full_fn_specialization_keeps_primary_deduction_and_overload_identity() {
        let mut reg = d208_reg(
            "struct vrange { int kind; };\n\
             struct irange : vrange {};\n\
             struct prange : vrange {};\n\
             template <typename T> bool is_a (vrange &v) { return 0; }\n\
             template <typename T> bool is_a (const vrange &v) { return 1; }\n\
             template <> bool is_a <irange> (vrange &v);\n\
             template <> bool is_a <irange> (vrange &v) { return 1; }\n\
             template <typename T> int pick (T x) { return 1; }\n\
             template <> int pick <int> (int x) { return 7; }\n",
        );
        let is_a_specs: Vec<usize> = reg
            .templates
            .iter()
            .enumerate()
            .filter(|(_, td)| {
                td.name == "is_a"
                    && td.explicit_spec_args == Some(vec![MangleType::Class("irange".to_string())])
            })
            .map(|(idx, _)| idx)
            .collect();
        assert_eq!(is_a_specs.len(), 1, "声明式与定义式必须并成同一全特化");
        let is_a_spec = is_a_specs[0];
        assert_eq!(
            reg.call_candidates_named("is_a")[0].0,
            is_a_spec,
            "显式特化必须先于同签名主模板参与候选决议"
        );

        let mutable_range = MangleType::lref(Box::new(MangleType::Class("vrange".to_string())));
        let const_range = MangleType::lref_cv(
            crate::cpp::mangle::CvBits::CONST,
            Box::new(MangleType::Class("vrange".to_string())),
        );
        let mutable_irange = MangleType::lref(Box::new(MangleType::Class("irange".to_string())));
        let mutable_prange = MangleType::lref(Box::new(MangleType::Class("prange".to_string())));
        let const_irange = MangleType::lref_cv(
            crate::cpp::mangle::CvBits::CONST,
            Box::new(MangleType::Class("irange".to_string())),
        );
        let const_prange = MangleType::lref_cv(
            crate::cpp::mangle::CvBits::CONST,
            Box::new(MangleType::Class("prange".to_string())),
        );
        fn first_param(td: &TemplateDecl) -> Option<&MangleType> {
            match &td.decl {
                CppDecl::FreeFn { params, .. } => params.first().map(|(_, ty)| ty),
                _ => None,
            }
        }
        let primary_mutable = reg
            .templates
            .iter()
            .enumerate()
            .find(|(_, td)| {
                td.name == "is_a"
                    && td.explicit_spec_args.is_none()
                    && first_param(td).is_some_and(|ty| type_key(ty) == type_key(&mutable_range))
            })
            .map(|(idx, _)| idx)
            .expect("非 const 主模板必须保留");
        let primary_const = reg
            .templates
            .iter()
            .enumerate()
            .find(|(_, td)| {
                td.name == "is_a"
                    && td.explicit_spec_args.is_none()
                    && first_param(td).is_some_and(|ty| type_key(ty) == type_key(&const_range))
            })
            .map(|(idx, _)| idx)
            .expect("const 主模板必须保留");

        let explicit = |ty: &str, arg: &MangleType| {
            reg.normalize_args_for_call(
                "is_a",
                &[MangleType::Class(ty.to_string())],
                &[Some(arg.clone())],
                &[Some(arg.clone())],
            )
            .expect("显式调用必须命中候选")
            .0
        };
        assert_eq!(explicit("irange", &mutable_range), is_a_spec);
        assert_eq!(explicit("prange", &mutable_range), primary_mutable);
        assert_eq!(explicit("irange", &const_range), primary_const);
        assert_eq!(explicit("irange", &mutable_irange), is_a_spec);
        assert_eq!(explicit("prange", &mutable_prange), primary_mutable);
        assert_eq!(explicit("irange", &const_irange), primary_const);
        assert_eq!(explicit("prange", &const_prange), primary_const);
        assert!(
            reg.resolve_args(
                &reg.templates[is_a_spec],
                &[MangleType::Class("prange".to_string())],
            )
            .is_none(),
            "全特化不得接受其他显式实参"
        );

        let pick_spec = reg
            .deduce_for_call("pick", &[MangleType::Int])
            .expect("隐式调用必须借主模板形参推导")
            .0;
        assert_eq!(reg.templates[pick_spec].explicit_spec_args, Some(vec![MangleType::Int]));
        let pick_primary = reg
            .deduce_for_call("pick", &[MangleType::Long])
            .expect("其他类型仍须选中主模板")
            .0;
        assert!(reg.templates[pick_primary].explicit_spec_args.is_none());

        let spec_inst = reg
            .instantiate_fn_at(is_a_spec, "is_a", &[MangleType::Class("irange".to_string())])
            .expect("全特化体必须实例化");
        let primary_inst = reg
            .instantiate_fn_at(primary_mutable, "is_a", &[MangleType::Class("prange".to_string())])
            .expect("主模板体必须实例化");
        assert_eq!(returned_int(&spec_inst), Some(1));
        assert_eq!(returned_int(&primary_inst), Some(0));
        assert_ne!(
            TemplateRegistry::fn_inst_key(
                is_a_spec,
                "is_a",
                &[MangleType::Class("irange".to_string())],
            ),
            TemplateRegistry::fn_inst_key(
                primary_mutable,
                "is_a",
                &[MangleType::Class("irange".to_string())],
            ),
            "同名同实参的不同候选不得共用实例缓存"
        );
    }

    #[test]
    fn derived_reference_fallback_keeps_exact_overload_priority() {
        let mut reg = d208_reg(
            "struct base { };\n\
             struct derived : base { };\n\
             template <typename T> int choose (base &v) { return 1; }\n\
             template <typename T> int choose (T &v) { return 2; }\n",
        );
        let derived_ref = MangleType::lref(Box::new(MangleType::Class("derived".to_string())));
        let (idx, args) = reg
            .normalize_args_for_call(
                "choose",
                &[MangleType::Class("derived".to_string())],
                &[Some(derived_ref.clone())],
                &[Some(derived_ref)],
            )
            .expect("派生引用必须命中精确重载");
        let inst = reg
            .instantiate_fn_at(idx, "choose", &args)
            .expect("精确重载必须实例化");
        assert_eq!(returned_int(&inst), Some(2));
    }

    /// D495 的行为件: 两枚只差 tag 的构造模板, **选中哪一枚要由实参定, 不由注册顺序定**。
    ///
    /// 五格各锁一种坏形状 (前四格是修前实测会翻的):
    ///  * 声明顺序翻转 ⇒ 归属不跟着翻 (修前 `find_map` 取注册表里的第一枚, 翻转就翻值,
    ///    正是 `D480` 起手站点名的那条静默错值形态);
    ///  * 派生类实参交进**基类**那一枚 tag ⇒ 候选仍在 ([conv.ptr] 的切片);
    ///  * 只剩一枚候选 ⇒ 这一问**不开火** (单候选的 TU 今天可编, 换成硬错就是把成功
    ///    升级成失败, `D87` 的红线);
    ///  * 实参与两枚 tag 都不相干 ⇒ 两条都筛掉, 交回 `None` 让调用侧如实报缺实体,
    ///    不许挑一枚「大概能转」的物化出来;
    ///  * 依赖形参 (`const C0 &`) 的绑定仍归推导问 —— 这一问把它让开, 不代它决定。
    #[test]
    fn d495_the_tag_parameter_picks_the_ctor_candidate() {
        let tag_of = |td: &TemplateDecl| match &td.decl {
            CppDecl::Ctor { params, .. } => params
                .iter()
                .find(|(_, t)| matches!(t, MangleType::Class(_)))
                .map(|(_, t)| t.clone()),
            _ => None,
        };
        let ask = |reg: &TemplateRegistry, arg: &str| -> Option<String> {
            let (idx, _) =
                reg.deduce_for_ctor("A", &[MangleType::Class(arg.to_string()), MangleType::Int])?;
            tag_of(&reg.templates[idx]).map(|t| format!("{t:?}"))
        };
        let in_order = d208_reg(
            "struct hungry { int v; };\n struct full { int v; };\n struct deep : full { int w; };\n\
             struct bogus { int v; };\n\
             struct A {\n\
             template<typename C0> A (full, const C0 &x) {}\n\
             template<typename C0> A (hungry, const C0 &x) {}\n};\n",
        );
        let swapped = d208_reg(
            "struct hungry { int v; };\n struct full { int v; };\n struct deep : full { int w; };\n\
             struct bogus { int v; };\n\
             struct A {\n\
             template<typename C0> A (hungry, const C0 &x) {}\n\
             template<typename C0> A (full, const C0 &x) {}\n};\n",
        );
        for reg in [
            (&in_order, "声明序 full 在前"),
            (&swapped, "声明序 hungry 在前"),
        ] {
            let (r, label) = reg;
            assert_eq!(
                r.ctor_candidates_of("A").len(),
                2,
                "{label}: 两枚 tag 构造都要进候选表 (D460 的指纹守卫)"
            );
            assert_eq!(ask(r, "full"), Some("Class(\"full\")".into()), "{label}");
            assert_eq!(ask(r, "hungry"), Some("Class(\"hungry\")".into()), "{label}");
            // 派生 → 基类: 实参 `deep` 只能进 `full` 那一枚, 不许被 `hungry` 抢走,
            // 也不许被这一问筛成「无候选」。
            assert_eq!(ask(r, "deep"), Some("Class(\"full\")".into()), "{label} + 切片");
            assert_eq!(
                ask(r, "bogus"),
                None,
                "{label}: 两枚 tag 都不相干时交回 None, 不挑一枚「大概能转」的物化"
            );
        }
        // 单枚候选: 这一问不开火, 行为与修前逐字相同 (`bogus` 也照样选中)。
        let single = d208_reg(
            "struct bogus { int v; };\n struct S {\n template<typename C0> S (full, const C0 &x) {}\n};\n",
        );
        assert_eq!(
            single
                .deduce_for_ctor("S", &[MangleType::Class("bogus".to_string()), MangleType::Int])
                .map(|(i, _)| i),
            single.ctor_candidates_of("S").first().map(|(i, _)| *i),
            "候选只有一枚时不得开火: 把今天能编的单候选 TU 换成硬错不是本条要收的账"
        );
    }

    /// `D591` [dcl.enum]/2 + [class.keys]/2: 类模板体里的**成员枚举**是一个类型名, 实例化之后
    /// 它的**类型名**必须与嵌套类走同一座编码器 (摊平成 `nested_instance_name(实例名, 短名)`)，
    /// 于是限定链末跳 `typename tr<T>::from_int` 交回的名字**带着属主**且全局唯一。
    ///
    /// 修前那一臂交回 `Class("from_int")` (裸短名)，能不能解出来只看别的遍有没有顺带登记过
    /// 同名符号 —— 实测 `/tmp/d591/p8.cpp` 绿而 `/tmp/d591/p2.cpp` 红，差的只是语句顺序。
    ///
    /// 三面牙:
    ///  * 结构 —— 实例体里枚举的类型名是摊平名，而**枚举项名不动** (`dummy` 还是 `dummy`:
    ///    改名覆盖的只是 [temp.local]/1 那一对类型名拼写)。
    ///  * 行为 —— 链对**两种拼写各认一次** (源短名 `from_int` 与摊平名)，且答案都是体里
    ///    登记的那枚名字。只认短名 ⇒ 改名后链上查无此人 (实测第一步就退成 `实例::成员` 文本)，
    ///    只认摊平名 ⇒ 书写侧的源短名再也折不动。
    ///  * 反向 —— 主模板**源体**不许被改名 (`class_rename` 为空那一支)，否则同一份源码里
    ///    `tr<T>::from_int` 的书写名与登记表就长期不一致。
    #[test]
    fn d591_member_enum_of_an_instance_flattens_its_type_name() {
        let src = "template<typename T> struct tr { enum from_int { dummy = 3 }; };\n";
        let mut reg = d208_reg(src);
        let CppDecl::Class(body) = reg
            .instantiate_class("tr", &[MangleType::Int])
            .expect("D591: `tr<int>` 必须产得出实例")
        else {
            panic!("D591: 实例必须是类体");
        };
        let inst_name = body.name.clone();
        let flat = nested_instance_name(&inst_name, "from_int");
        assert_ne!(flat, "from_int", "D591: 摊平名必须带上实例属主 (实例名 `{inst_name}`)");
        let (enum_name, variants) = body
            .members
            .iter()
            .find_map(|m| match m {
                CppDecl::Enum { name, variants, .. } => Some((name.clone(), variants.clone())),
                _ => None,
            })
            .expect("D591: 实例体里必须留着那枚成员枚举");
        assert_eq!(
            enum_name, flat,
            "D591: 实例体的成员枚举**类型名**必须按 `nested_instance_name` 摊平"
        );
        assert_eq!(
            variants.first().map(|v| v.0.as_str()),
            Some("dummy"),
            "D591: 改名只覆盖类型名这一对拼写, 枚举项名必须原样留着"
        );

        for link in ["from_int", flat.as_str()] {
            assert_eq!(
                reg.resolve_type_chain("tr", &[MangleType::Int], &[TplSegment::new(link)]),
                Some(MangleType::Class(flat.clone())),
                "D591: 链末跳是成员枚举时, 两种拼写都要认, 且答案必须带属主 (链接入 `{link}`)"
            );
        }

        // 反向面: **源体**不动 —— 改名只发生在真正实例化那一支 (`class_rename.is_some()`)。
        // 源体要是跟着改, 书写侧的 `tr<T>::from_int` 与登记表就长期不一致 (静默错类型的形状)。
        let mut p = crate::cpp::parser::CppParser::new(src.as_bytes(), "unit.cpp");
        let decls = p.parse_top_level().expect("D591: 夹具必须 parse 通过");
        let source_enum_name = decls
            .iter()
            .find_map(|d| match d {
                CppDecl::Template { decl, .. } => match &**decl {
                    CppDecl::Class(c) => c.members.iter().find_map(|m| match m {
                        CppDecl::Enum { name, .. } => Some(name.clone()),
                        _ => None,
                    }),
                    _ => None,
                },
                _ => None,
            })
            .expect("D591: 主模板源体里必须留着那枚枚举");
        assert_eq!(
            source_enum_name, "from_int",
            "D591: 主模板**源体**的枚举名不许被摊平 (只有实例化那一条臂改名)"
        );
    }

    /// D592 的行为件 + 形状件：一条**依赖限定别名**用作模板实参时，必须折成它所表示的
    /// 类型，而不是留在书写的链形态上。
    ///
    /// 判据不是「链能不能解」—— [`Self::fold_arg`] 早就把链交给 [`Self::resolve_type_chain`]。
    /// 坏在**时机**：那条路只认 `inst_cache`（旧注释写着「实例必须已在缓存里，由引用点触发
    /// 实例化」），而 `instantiate_class` 折实参这一步恰恰发生在任何实例被建起来**之前** ⇒
    /// 头段还在缓存外 ⇒ 链折不动 ⇒ 两个实参两个键 ⇒ 偏特 `is_same<A,A>` 选不中，
    /// **编得过、静默交 `0`**（实测修前 `/tmp/d592/m0.cpp` 的 a/e 两格）。
    /// 因此这一族件全部**不调用** `instantiate_class`：把「谁先建实例」的顺序运气从判据里
    /// 摘掉，剩下的才是按需解析本身。
    ///
    ///  * 正向 —— 头段直接是实例（`tr_typedef<int>::val` → `int`）、别名指向另一条链
    ///    （`use_p<int>::ty`）、三跳链（`deep<short>::ty2`）三种形状都折到底。
    ///  * 反向①（不许塌）—— `tr_typedef<long>::val` 折成 `long` 而**不是** `int`：
    ///    按需建体只能按实参建，塌成同一个就是静默错类型（红线）。
    ///  * 反向②（不许猜）—— 头段不是注册过的类模板时链**原样留着**，交调用点如实硬诊断。
    ///  * 反向③（不许越界）—— 按需算体是**只读**的：`inst_cache` / `instance_dep_params`
    ///    在折叠前后都空，记账仍归真正实例化那一趟（`D301`/`D440`/`D451` 的账不能记两遍）。
    ///  * 形状件 —— 三臂（全特化 > 偏特化 > 主模板）的**决定**只有一座
    ///    （`plan_class_inst`，两个消费者：`instantiate_class` 与 `instance_class_of`），
    ///    实例身份的记账只有一处调用点。多出一处就是有人又复制了一遍匹配规则。
    #[test]
    fn d592_dependent_alias_chain_as_template_argument_folds_on_demand() {
        let src = "template <typename T> struct tr_typedef { typedef T val; };\n\
                   template <typename T> struct use_p { typedef typename tr_typedef<T>::val ty; };\n\
                   template <typename T> struct deep { typedef typename use_p<T>::ty ty2; };\n\
                   template <typename A, typename B> struct is_same { static const int v = 0; };\n\
                   template <typename A> struct is_same<A, A> { static const int v = 1; };\n";
        let chain = |name: &str, arg: MangleType, link: &str| MangleType::TplMember {
            name: name.to_string(),
            args: vec![arg],
            tail: vec![TplSegment::new(link)],
        };
        // 只读的一份注册表: 下面每一次折叠都不许偷偷把实例建起来 (反向③)。
        let reg = d208_reg(src);
        assert!(
            reg.inst_cache.is_empty() && reg.instance_dep_params.is_empty(),
            "D592: 夹具起点必须是「谁都没被实例化过」—— 否则测的是顺序运气"
        );

        for (who, ty, want) in [
            ("head", chain("tr_typedef", MangleType::Int, "val"), MangleType::Int),
            ("through", chain("use_p", MangleType::Int, "ty"), MangleType::Int),
            ("deep", chain("deep", MangleType::Short, "ty2"), MangleType::Short),
            // 反向①: 换一枚实参就是换一个类型, 折叠只认目标, 不认短名。
            ("diff", chain("tr_typedef", MangleType::Long, "val"), MangleType::Long),
        ] {
            assert_eq!(
                reg.fold_args(std::slice::from_ref(&ty))[0],
                want,
                "D592: 依赖别名实参 `{who}` 必须折成它所表示的类型 ([temp.arg.type]/3)"
            );
        }

        // 反向②: 头段没有那枚模板 ⇒ 折不动就原样留着 (绝不猜一个同名成员的类型)。
        let bogus = chain("no_such_tpl", MangleType::Int, "val");
        assert_eq!(
            reg.fold_args(std::slice::from_ref(&bogus))[0],
            bogus,
            "D592: 折不动的链必须原样交回, 由调用点如实硬诊断"
        );

        assert!(
            reg.inst_cache.is_empty() && reg.instance_dep_params.is_empty(),
            "D592: 按需算体是只读的 —— 缓存与 D440 的账仍归真正实例化那一趟"
        );

        // 同一个决定走通到实例化: 偏特由**折到底**的实参表选中。
        let mut reg = d208_reg(src);
        let picked = reg
            .instantiate_class(
                "is_same",
                &[chain("tr_typedef", MangleType::Int, "val"), MangleType::Int],
            )
            .expect("D592: `is_same<tr_typedef<int>::val, int>` 必须产得出实例");
        let CppDecl::Class(c) = &picked else {
            panic!("D592: 实例必须是类体");
        };
        assert_eq!(
            c.name,
            instantiated_class_name("is_same", &[MangleType::Int, MangleType::Int]),
            "D592: 偏特 `is_same<A,A>` 必须由这条链实参选中 (实例名两侧都是 int)"
        );
        assert!(
            !reg.inst_cache.is_empty() && !reg.instance_dep_params.is_empty(),
            "D592: 真正的实例化那一趟才记账"
        );

        // 形状件: 决定一座、两个消费者; 记账调用点唯一。
        // 刻度只量**生产侧**: 本件自己就把判据写在源码文本里，整文件计数会把自己算进去。
        let text = include_str!("template.rs");
        let production = text.split("\n#[cfg(test)]").next().unwrap_or(text);
        let count = |needle: &str| -> usize { production.split(needle).count().saturating_sub(1) };
        assert_eq!(count("fn plan_class_inst("), 1, "D592: 三臂匹配只能有一座");
        assert_eq!(
            count(".plan_class_inst("),
            2,
            "D592: 这一决定的消费者固定是 instantiate_class + instance_class_of 两处"
        );
        assert_eq!(
            count("self.note_instance_identity("),
            1,
            "D592: 实例身份记账只有一个调用点 (三臂共用同一份 plan, 不各记一遍)"
        );
    }

    /// D595 的行为件 + 形状件：非类型实参是**具名常量**时，两侧都折成它所代表的**值**。
    ///
    /// 修前缺的是两半，而且**两侧各缺一半**：
    ///  * 实参侧 —— 类体常量求值的环境只收本类自己那几枚，`static const int v = K_A;`
    ///    里那个属于**包围作用域**的枚举量没人求值（[basic.lookup.unqual]/1 在注册表里
    ///    没有对应物）⇒ `Ow::inner<T>::v` 恒折不出；
    ///  * 模式侧 —— `pd<T, Ow::K_A>` 那一格是 `Concrete("Ow_K_A")`，一个**名字键**。
    /// 两侧同时停在名字上才「碰巧比得中」：实测靶写在 `namespace` 里绿、搬进 `struct` 里红
    /// ⇒ 那份绿是运气，不是判据（这正是本站要消掉的东西）。
    ///
    ///  * 正向 —— 命名空间枚举量 / **类作用域**枚举量 / 默认式（`Ow::inner<T>::v`，它的初值
    ///    要靠词法外层链才求得出）三种书写全部折成 `n1`；
    ///  * 反向① —— 同一枚枚举的另一个枚举量折成 `n2`：折成值 ≠ 把不同值并成一格；
    ///  * 反向② —— `Ow::kind` 是**类型名**，常量查找不许吃它（吃了就是「两个类型一个键」）；
    ///  * 反向③ —— 认不出的名字（`Ow::NOT_THERE`）原样留着，绝不编一个值
    ///    （与 `d208_unfoldable_default_never_fabricates_a_value` 同一姿态）；
    ///  * 本义件 —— `pd<int>` / `pd<int, 1>` / `pd<int, Ow::K_A>` 三种书写必须是**同一个实例名**
    ///    （[temp.type]/1；名字键做不到这一条，它只能让两种书写互比相等）。
    ///  * 模式侧件 —— 偏特化**书写**里的具名常量 (`qd<T, ns::K_A>`) 同样折成值，于是
    ///    `qd<int, 1>` 与 `qd<int, ns::K_A>` 是一个实例；同一枚举的另一枚枚举量不许并进来。
    ///  * 模式侧**裸名**件 —— `bt<T1,T2,VAR,VAR>`：查找第一层是「声明所在的那一级作用域」，
    ///    不是它的外层；这一形是语料 17 枚 TU 的榜首（gcc/wide-int.h 的 `binary_traits`）。
    ///  * 形状件 —— 那张表只有一个填入口 (`index_scope_consts`) 与一个读取口
    ///    (`scope_const`)，四处 caller（全局 / 命名空间 / 类体的限定名与短名两键）共用它：
    ///    类作用域与命名空间作用域若各走一套取值口径，本站量到的「一边绿一边红」就会长期存在。
    #[test]
    fn d595_named_constant_template_argument_folds_to_its_value() {
        let src = "\
namespace ns { enum kind { K_A = 1, K_B = 2 }; }
struct Ow { enum kind { K_A = 1, K_B = 2 }; template<typename T> struct inner { static const int v = K_A; }; };
template<typename T, int PT = Ow::inner<T>::v> struct pd { static const int rank = 0; };
template<typename T> struct pd<T, 1> { static const int rank = 7; };
template<typename T, int PT> struct qd { static const int rank = 0; };
template<typename T> struct qd<T, ns::K_A> { static const int rank = 5; };
struct A {}; struct B {};
namespace wi { enum precision_type { FLEX, VAR = 3 };
template<typename T> struct it;
template<typename T1, typename T2, enum precision_type P1 = it<T1>::pt, enum precision_type P2 = it<T2>::pt> struct bt;
template<typename T1, typename T2> struct bt<T1, T2, VAR, VAR> { static const int mark = 5; };
template<typename T1, typename T2> struct bt<T1, T2, FLEX, FLEX> { static const int mark = 9; };
template<typename T> struct it { static const enum precision_type pt = VAR; };
}
";
        let mut reg = d208_reg(src);
        let cls = |n: &str| MangleType::Class(n.to_string());

        // 正向: 三种书写都折成常量所代表的值。
        for (who, written, want) in [
            ("ns 限定名", cls("ns::K_A"), MangleType::NonType(1)),
            ("类作用域限定名 (本站新增)", cls("Ow::K_A"), MangleType::NonType(1)),
            ("同一枚举的另一项", cls("Ow::K_B"), MangleType::NonType(2)),
        ] {
            assert_eq!(
                reg.fold_args(std::slice::from_ref(&written))[0],
                want,
                "D595: `{who}` 必须折成值 ([temp.arg.nontype])"
            );
        }
        let norm = reg.normalize_template_id("pd", &[MangleType::Int]);
        assert_eq!(
            d208_keys(&norm),
            vec!["int".to_string(), "n1".to_string()],
            "D595: 默认式 `Ow::inner<T>::v` 的初值在**包围类作用域**里, 词法外层链不通就折不出"
        );

        // 反向②③: 类型名与认不出的名字一律不动。
        for (who, n) in [
            ("枚举类型名", "Ow::kind"),
            ("表里没有的名字", "Ow::NOT_THERE"),
        ] {
            let got = &reg.fold_args(&[cls(n)])[0];
            assert!(
                matches!(got, MangleType::Class(_)),
                "D595: `{who}` (`{n}`) 不许被常量查找吃掉, 实得 {got:?}"
            );
        }

        // 本义: 三种书写 = 一个实例名 ([temp.type]/1)。
        let mut names: Vec<String> = Vec::new();
        for spelling in ["int", "int, 1", "int, Ow::K_A"] {
            let args = reg
                .written_spec_args("pd", spelling)
                .unwrap_or_else(|| panic!("D595: 书写 `{spelling}` 必须能解析"));
            let inst = reg
                .instantiate_class("pd", &args)
                .expect("D595: pd 的三种书写都要实例化");
            let CppDecl::Class(c) = &inst else {
                panic!("D595: 实例必须是类体");
            };
            assert!(
                c.members.iter().any(|m| matches!(
                    m,
                    CppDecl::MemberVar { name, init: Some(e), .. }
                        if name == "rank" && matches!(e, CppExpr::IntLit(7))
                )),
                "D595: `{spelling}` 必须选中偏特化体 (rank=7), 实得 {:?}",
                c.members
            );
            names.push(c.name.clone());
        }
        assert_eq!(
            names[0], names[2],
            "D595: `pd<int>` 与 `pd<int, Ow::K_A>` 是同一个实例 (修前两侧各停在名字与子式上)"
        );
        assert_eq!(
            names[1], names[2],
            "D595: `pd<int, 1>` 与 `pd<int, Ow::K_A>` 是同一个实例 —— 名字键做不到这一条"
        );

        // 模式侧: 偏特化**书写**里放具名常量 (`qd<T, ns::K_A>`) 时, 那一格必须走同一座真源
        // 折成值。只补实参侧时 `qd<int, ns::K_A>` 停在名字键上, 与 `qd<int, 1>` 分裂成两个
        // 实例 (实测 `r9.cpp` / `a_ns_tmpl.cpp` 加前两半反而更红的那一形)。
        let mut qd_names: Vec<String> = Vec::new();
        for spelling in ["int, 1", "int, ns::K_A"] {
            let args = reg
                .written_spec_args("qd", spelling)
                .unwrap_or_else(|| panic!("D595: 书写 `qd<{spelling}>` 必须能解析"));
            let inst = reg
                .instantiate_class("qd", &args)
                .unwrap_or_else(|| panic!("D595: `qd<{spelling}>` 必须实例化"));
            let CppDecl::Class(c) = &inst else {
                panic!("D595: 实例必须是类体");
            };
            assert!(
                c.members.iter().any(|m| matches!(
                    m,
                    CppDecl::MemberVar { name, init: Some(e), .. }
                        if name == "rank" && matches!(e, CppExpr::IntLit(5))
                )),
                "D595: `qd<{spelling}>` 必须选中模式里写具名常量的那一枚偏特化, 实得 {:?}",
                c.members
            );
            qd_names.push(c.name.clone());
        }
        assert_eq!(
            qd_names[0], qd_names[1],
            "D595: `qd<int, 1>` 与 `qd<int, ns::K_A>` 是同一个实例 (模式侧折值, [temp.class.spec])"
        );
        // 反向: 同一枚举的另一枚枚举量不许并进那一格 (折成值 ≠ 把具名常量当通配)。
        let args = reg
            .written_spec_args("qd", "int, ns::K_B")
            .expect("D595: `qd<int, ns::K_B>` 必须能解析");
        let inst = reg
            .instantiate_class("qd", &args)
            .expect("D595: `qd<int, ns::K_B>` 必须实例化");
        let CppDecl::Class(c) = &inst else {
            panic!("D595: 实例必须是类体");
        };
        assert!(
            !qd_names.contains(&c.name)
                && c.members.iter().any(|m| matches!(
                    m,
                    CppDecl::MemberVar { name, init: Some(e), .. }
                        if name == "rank" && matches!(e, CppExpr::IntLit(0))
                )),
            "D595: `qd<int, ns::K_B>` (=2) 不许落到 `ns::K_A` 那一枚偏特化上, 实得 {:?}",
            c.members
        );

        // 模式侧的**裸名**那一形 (实测 = 语料 17 枚 TU 的榜首, gcc/wide-int.h:432-435 的
        // `binary_traits` + :450 的偏特化): 偏特化书写在 `namespace wi` 里, 模式段也写成裸
        // 枚举量 `VAR`。[basic.lookup.unqual]/1 的查找**第一层就是声明所在的那一级作用域**,
        // 只走「词法外层链」会跳过这一层 ⇒ 偏特化永不选中 ⇒ 链末 `::result_type` 只能落回
        // 没有体的前置声明 (`cannot resolve qualified type-id`)。
        let mut bt: Vec<(String, Option<i64>)> = Vec::new();
        for spelling in [
            "A, B",
            "A, B, wi::VAR, wi::VAR",
            "A, B, 3, 3",
            "A, B, wi::FLEX, wi::FLEX",
        ] {
            let args = reg
                .written_spec_args("bt", spelling)
                .unwrap_or_else(|| panic!("D595: 书写 `bt<{spelling}>` 必须能解析"));
            let inst = reg
                .instantiate_class("bt", &args)
                .unwrap_or_else(|| panic!("D595: `bt<{spelling}>` 必须实例化"));
            let CppDecl::Class(c) = &inst else {
                panic!("D595: 实例必须是类体");
            };
            bt.push((
                c.name.clone(),
                c.members.iter().find_map(|m| match m {
                    CppDecl::MemberVar {
                        name,
                        init: Some(CppExpr::IntLit(v)),
                        ..
                    } if name == "mark" => Some(*v),
                    _ => None,
                }),
            ));
        }
        for (i, spelling) in ["A, B", "A, B, wi::VAR, wi::VAR", "A, B, 3, 3"]
            .iter()
            .enumerate()
        {
            assert_eq!(
                bt[i],
                (bt[0].0.clone(), Some(5)),
                "D595: `bt<{spelling}>` 必须选中模式里写裸枚举量 `VAR` 的那一枚偏特化 (mark=5) —— \
                 默认段 `it<T1>::pt` 与裸名 `VAR` 都得先折成值"
            );
        }
        assert_eq!(
            bt[3].1,
            Some(9),
            "D595: `bt<A, B, wi::FLEX, wi::FLEX>` (=0,0) 必须落进 `FLEX, FLEX` 那一枚, 不许并进 `VAR` (=3)"
        );
        assert_ne!(bt[3].0, bt[0].0, "D595: 两枚偏特化的实例名必须不同 (同名 = 值被并成一格)");

        // 形状件: 一张表, 一个读取口。填表侧只许从 `index_scope_consts` 走 (定义一次 +
        // 类体两个键形两处); 命名空间/全局那两处填表在 native 侧, 由行为件的
        // `ns::K_A` 那一格钉住 —— 它红就说明命名空间那一处没填上。
        let text = include_str!("template.rs");
        let production = text.split("\n#[cfg(test)]").next().unwrap_or(text);
        let count = |needle: &str| -> usize { production.split(needle).count().saturating_sub(1) };
        assert_eq!(
            count("fn index_scope_consts("),
            1,
            "D595: 填表入口只有一座 (类 / 命名空间 / 全局三个 caller 共用它, 不许各写一份取值口径)"
        );
        assert_eq!(
            count(".index_scope_consts("),
            2,
            "D595: template.rs 侧的填表点固定是「限定名 + 短名」两形 (native 侧另有全局/命名空间两处)"
        );
        let native = include_str!("native.rs");
        let native_prod = native.split("\n#[cfg(test)]").next().unwrap_or(native);
        assert_eq!(
            native_prod
                .split(".index_scope_consts(")
                .count()
                .saturating_sub(1),
            2,
            "D595: native 侧「全局」与「命名空间」两处填表必须共用同一座入口 —— 少一处, \
             行为件的 `ns::K_A` 那一格就会红"
        );
        assert_eq!(
            count("self.scope_consts.get("),
            1,
            "D595: 这张表的读取口只有一个 (`scope_const`), 别处再直取就是第二套口径"
        );
    }

    /// D603: **枚名自己是一级作用域** ([basic.lookup.qual]/1)。
    ///
    /// 行为件: 全局枚 / 命名空间枚 / 成员枚三形经限定拼写都要折成值 —— 折不出的后果不是
    /// 报错而是实参停在「一个名字」上: 实例按名建键, 实例体里 `char buf[V]` 的边界折不出,
    /// 字段退化成 1 字节 (实测 `sizeof (Sized<(int) G14::gz>)` 读 1 / g++ 6)。
    /// 反向件: 两个类各有一枚同名 `enum E` 时, **短名**那一格不许存在 —— 挂了短名键就是把
    /// `E::v` 的值安到「先登记的那枚」头上, 是静默错值 (D208 给 `resolve_bare_nttp_name`
    /// 立的同一道护栏)。
    /// 形状件: 这张表只有一座写入口。
    #[test]
    fn d603_enum_name_is_itself_a_const_scope_in_the_registry() {
        let src = "\
enum G14 : int { gz = 6 };
namespace ns { enum N14 : int { nz = 5 }; }
struct Outer { enum O14 : int { oz = 3 }; };
struct P { enum E { v = 1 }; };
struct Q { enum E { v = 2 }; };
";
        let reg = d208_reg(src);
        for (who, written, want) in [
            ("全局枚的限定拼写", "G14::gz", MangleType::NonType(6)),
            ("命名空间里的枚", "ns::N14::nz", MangleType::NonType(5)),
            ("成员枚的完整路径", "Outer::O14::oz", MangleType::NonType(3)),
        ] {
            assert_eq!(
                reg.fold_args(&[MangleType::Class(written.to_string())])[0],
                want,
                "D603: `{who}` 必须折成枚量所代表的值 ([temp.arg.nontype])"
            );
        }
        // 反向件: 歧义的短名那一格不许有值。
        assert_eq!(
            reg.fold_args(&[MangleType::Class("E::v".to_string())])[0],
            MangleType::Class("E::v".to_string()),
            "D603: 两类同名成员枚时注册表不许挂 `E` 这枚短名键 (安错就是静默错值)"
        );

        let text = include_str!("template.rs");
        let production = text.split("\n#[cfg(test)]").next().unwrap_or(text);
        let count = |needle: &str| production.split(needle).count() - 1;
        assert_eq!(count("fn index_scope_consts("), 1, "D603: 填表入口仍只有一座");
        assert_eq!(
            count("table.entry(key)"),
            1,
            "D603: `scope_consts` 的写入只许走 `merge` 这一座 (枚作用域与声明级作用域共用它)"
        );
    }

    /// D610: 模板实参里**省掉属主的枚限定拼写** (`E14::z` 写在属主 `A` 的作用域里) 也必须
    /// 折成值。
    ///
    /// 行为件: 成员枚与命名空间枚两形的相对拼写各折一次; 折出的值参与实例命名, 于是
    /// 「同一个特化的两种拼写」必须落进**同一个键** (D170 红线 —— 两枚实体意味着两份布局)。
    /// 不许猜件: 同名枚有两枚及以上 (`P::Dup` / `Q::Dup`, 或全局 `Shadow` + 成员 `Shadow`)
    /// 时**整条不动** —— 注册表手上没有书写点的词法作用域, 挑一枚就是静默错值 (D208 护栏)。
    /// 形状件: 前缀表只有一座写入口、一座读取口, 取值仍只有 `scope_const` 那三个问句。
    #[test]
    fn d610_relative_enum_qualifier_folds_only_under_a_unique_owner() {
        let src = "\
enum Shadow : int { sv = 1 };
struct S { enum Shadow : int { sv = 9 }; };
struct P { enum Dup { v = 2 }; };
struct Q { enum Dup { v = 5 }; };
struct A { enum E14 : int { z = 4 }; };
namespace n { enum EN : int { w = 5 }; }
template <int V> struct Box { static const int got = V; };
";
        let reg = d208_reg(src);
        let fold = |n: &str| reg.fold_args(&[MangleType::Class(n.to_string())])[0].clone();
        assert_eq!(
            fold("E14::z"),
            MangleType::NonType(4),
            "D610: 成员枚的相对拼写 `E14::z` 必须按唯一属主补出 `A::E14` 再取值"
        );
        assert_eq!(
            fold("EN::w"),
            MangleType::NonType(5),
            "D610: 命名空间枚的相对拼写同样只有一位属主, 必须折出值"
        );
        assert_eq!(
            fold("A::E14::z"),
            MangleType::NonType(4),
            "D610: 完整拼写本来就是绿的 (D603 那一半), 本站不许把它翻红"
        );
        // 身份件: 两种拼写同一个键 —— 键由折叠后的实参表算, 与书写形态无关 ([temp.type]/1)。
        assert_eq!(
            TemplateRegistry::key_for("Box", &[fold("E14::z")]),
            TemplateRegistry::key_for("Box", &[fold("A::E14::z")]),
            "D610: 相对拼写与限定拼写落成两枚实体 = 同一个特化两份布局 (D170 红线)"
        );
        // 不许猜件 (歧义一律不动): 两类同名成员枚 / 全局枚遮蔽成员枚。
        for amb in ["Dup::v", "Shadow::sv"] {
            assert_eq!(
                fold(amb),
                MangleType::Class(amb.to_string()),
                "D610: 同名枚不止一枚属主时注册表不许挑一枚 —— 书写点的词法作用域它手上没有"
            );
        }
        // 枚名自己是**类型**, 不是常量: `A::E14` 这一形原样保留 (D595 第一条护栏)。
        assert_eq!(
            fold("A::E14"),
            MangleType::Class("A::E14".to_string()),
            "D610: 补作用域那一段只在「末段是枚量」时开火, 枚名本身是类型实参"
        );

        let text = include_str!("template.rs");
        let production = text.split("\n#[cfg(test)]").next().unwrap_or(text);
        let count = |needle: &str| production.split(needle).count() - 1;
        assert_eq!(count("fn note_const_scope("), 1, "D610: 前缀表只有一座写入口 (定义一次)");
        assert_eq!(
            count("self.note_const_scope("),
            1,
            "D610: 填表点只有 `index_scope_consts` 的枚举那一处, 别处再填就是第二套口径"
        );
        // rustfmt 会把字段与方法拆成多行；按非空白 token 数生产代码里的唯一读写口。
        let compact: String = production.split_whitespace().collect();
        assert_eq!(
            compact.matches("self.const_scope_prefixes.entry(").count(),
            1,
            "D610: 这张表的写入只在 `note_const_scope` 里"
        );
        assert_eq!(
            compact.matches("self.const_scope_prefixes.get(").count(),
            1,
            "D610: 这张表的读取只在歧义判定那一处"
        );
        let qcv = production
            .split("fn qualified_const_value(")
            .nth(1)
            .unwrap()
            .split("\n    fn ")
            .next()
            .unwrap();
        assert_eq!(
            qcv.split("self.scope_const(").count() - 1,
            3,
            "D610: 取值口径必须仍是「书写那一级 / 短名 / 唯一属主补段」三问, 全部走同一座 `scope_const`"
        );
        assert!(
            qcv.contains("if bare_prefix_count > 1"),
            "D610: 歧义先判再取值 —— 这句丢了, 上面两形 `Dup::v`/`Shadow::sv` 就会翻成静默错值"
        );
    }

    /// D611: [`TemplateRegistry::const_in_owner_chain`] 这条链的**语义**本身 —— 它是读取口
    /// (`Sema::scoped_enumerator_value`) 唯一的代答来源, 所以链的三条性质必须单独钉住:
    ///  **由内到外** (属主作用域赢全局)、**不含自己** (本类的成员枚不归这条链管)、
    ///  **只认单段限定符** (书写给了多段就不许重解)。
    ///
    /// 为什么测注册表而不是只测端到端: 端到端那一形 (`Box<Shadow::v>::got`) 走的正是
    /// `D611` 站夹具 `d611_shadowed_relative_enum_qualifier.cpp` 的 8 行 (与 g++ 逐字节对拍),
    /// 而这条链本身还服务 `D595` 的类内初值折叠 —— 它的顺序错了, 那边也会一起错,
    /// 但那一侧的读数要绕两道。
    #[test]
    fn d611_owner_chain_resolves_relative_qualifiers_inner_to_outer() {
        let src = "\
enum Shadow : int { v = 1 };
struct A { enum Shadow : int { v = 9 }; };
template <int N> struct Box { static const int got = N; };
";
        let mut reg = d208_reg(src);
        // 生产路正是这一形: 读取口手上只有**实例类名**, 链要经 `instance_identity` 回到主模板
        // 书写名 (`A::Box`) 才带得上属主 `A`。不种这一格, 实例名就只能落到全局那一格。
        reg.note_instance_identity("__dcc_template_A_Box_n9", "A::Box", &[MangleType::NonType(9)]);
        assert_eq!(
            reg.const_in_owner_chain("__dcc_template_A_Box_n9", "Shadow", "v"),
            Some(9),
            "D611: 实例类的链必须回到属主 —— 内层 `A::Shadow` 赢全局同名枚 (修前读 1)"
        );
        assert_eq!(
            reg.const_in_owner_chain("__dcc_template_Box_n9", "Shadow", "v"),
            Some(1),
            "D611: 查不到身份记录的名字落到「按书写名推链」那一步, 链尾恒为全局 —— \
             顶层主模板的实例因此仍答得出全局那枚 (这一格同时钉住链真的在走, 不是恒 `None`)"
        );
        assert_eq!(
            reg.const_in_owner_chain("__dcc_template_A_Box_n9", "A::Shadow", "v"),
            None,
            "D611: 书写已经给出多段作用域就不是相对拼写, 拿使用点的链重解它是静默错值的路"
        );
        assert_eq!(
            reg.const_in_owner_chain("", "Shadow", "v"),
            None,
            "D611: 没有包围类就没有链可走 —— 宁可交回 `None`"
        );
        assert_eq!(
            reg.const_in_owner_chain("__dcc_template_A_Box_n9", "Shadow", "nope"),
            None,
            "D611: 末段不是那枚枚里的枚举量就不答 (与 `D601`/`D605` 的枚身份判据同一口径)"
        );
        assert_eq!(
            reg.const_in_owner_chain("A", "Shadow", "v"),
            Some(1),
            "D611: 链**不含自己** —— `A::Shadow` 不归这条链管, 那一侧由 sema 的本类/基类链作答 \
             (这正是 `D611` 第三条准入不许被越过的理由)"
        );

        let text = include_str!("template.rs");
        let production = text.split("\n#[cfg(test)]").next().unwrap_or(text);
        let count = |needle: &str| production.split(needle).count() - 1;
        assert_eq!(
            count("fn const_in_owner_chain("),
            1,
            "D611: 这条链的代答入口只有一座 (它复用 `const_scope_chain` + `scope_const`, 自己不带任何取值规则)"
        );
        let body = production
            .split("fn const_in_owner_chain(")
            .nth(1)
            .unwrap()
            .split("\n    /// ")
            .next()
            .unwrap();
        assert!(
            body.contains("qualifier.contains(\"::\")"),
            "D611: 单段限定符那条护栏丢了, `Out::E::v` 这一形就会被按使用点重解"
        );
        assert_eq!(
            body.split("self.scope_const(").count() - 1,
            1,
            "D611: 链上每一格都只问同一座 `scope_const` —— 出现第二问就是第二套口径"
        );
    }

    /// D613 [basic.lookup.qual]/1 + [basic.lookup.classref]: 一枚**相对书写点**的
    /// template-id 名要按「谁写的」补全属主段, 而且**答不出就不补** (歧义与无归属一律
    /// 交回 `None`, 让既有口径原样失败 —— 抢一枚是静默错值)。
    ///
    /// 五个格: ① 书写点自己有; ② 书写点在**基类链**上找到 ([basic.lookup.classref],
    /// 正证 `w6` 那一形不许被收紧成假拒); ③ 书写点没有归属 ⇒ `None` (`w3` 那一形的判据,
    /// 本站只保证「不补」, 把它抬成硬错是既有 `canonical_name` 那一侧的事); ④ 两枚基类
    /// 各自命中 ⇒ 真歧义, `None`; ⑤ 书写已给出属主段时那一条就直接命中, 不重解。
    #[test]
    fn d613_member_template_home_is_the_writers_layer_and_never_guesses() {
        const SRC: &str = "struct A { template <int V> struct Box { static const int got = V; };\n\
             int f () { return (int) Box<4>::got; } };\n\
             struct C { template <int V> struct Box { static const int got = V; };\n\
             int f () { return (int) Box<7>::got; } };\n\
             struct B { int f () { return 0; } };\n\
             struct Base { template <int V> struct Box { static const int got = V; }; };\n\
             struct Derived : Base { int f () { return (int) Box<3>::got; } };\n";
        let mut p = crate::cpp::parser::CppParser::new(SRC.as_bytes(), "unit.cpp");
        let decls = p
            .parse_top_level()
            .expect("D613: 裸名成员模板书写必须 parse 通过");
        let reg = crate::cpp::native::collect_templates(&decls);
        // ① 同一枚裸名在两枚书写点作用域里是两个答案 —— 这正是 `z1`/`z3` 那一形修不动的原因。
        assert_eq!(
            reg.member_template_home("A", "Box").as_deref(),
            Some("A::Box"),
            "D613: `A` 里写的 `Box` 归 `A::Box`"
        );
        assert_eq!(
            reg.member_template_home("C", "Box").as_deref(),
            Some("C::Box"),
            "D613: `C` 里写的 `Box` 归 `C::Box` (同一 TU 两枚同名成员模板不合并)"
        );
        // ⑤ 书写已给出属主段 ⇒ 那一条本身就在表里, 原样命中。
        assert_eq!(
            reg.member_template_home("A", "A::Box").as_deref(),
            Some("A::Box"),
            "D613: 限定书写不许被重解成 `A::A::Box`"
        );
        // ② 基类链。
        assert_eq!(
            reg.member_template_home("Derived", "Box").as_deref(),
            Some("Base::Box"),
            "D613: [basic.lookup.classref] 沿基类链的那一问"
        );
        // ③ 书写点没有归属 ⇒ 不补 (反面件: 拿别类的同名成员模板安上来就是静默错值)。
        assert_eq!(
            reg.member_template_home("B", "Box"),
            None,
            "D613: `B` 根本没有成员模板 `Box` ⇒ 一个字都不许改"
        );
        // ④ 同一层两枚基类各自命中 ⇒ 真歧义, 不按声明顺序抢。
        const AMBIG: &str =
            "struct P { template <int V> struct Box { static const int got = V; }; };\n\
             struct Q { template <int V> struct Box { static const int got = V; }; };\n\
             struct R : P, Q { int f () { return (int) Box<1>::got; } };\n";
        let mut p = crate::cpp::parser::CppParser::new(AMBIG.as_bytes(), "unit.cpp");
        let decls = p
            .parse_top_level()
            .expect("D613: 双基类同形成员模板必须 parse 通过");
        let reg = crate::cpp::native::collect_templates(&decls);
        assert_eq!(
            reg.member_template_home("R", "Box"),
            None,
            "D613: 两枚基类各有 `Box` 时歧义不许猜 (猜中就是按声明顺序选实体)"
        );
        // 形状件: 一座问答, 一层一问, 不复抄 (只数 `#[cfg(test)]` 之前的生产代码)。
        let code = include_str!("template.rs")
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or("");
        for needle in [
            "fn member_template_home(",
            "fn member_home_in_layer(",
            "fn direct_base_names(",
        ] {
            assert_eq!(
                code.matches(needle).count(),
                1,
                "D613: `{needle}` 只许一座定义 (两份同形正是 `D612` 点名的漂移来源)"
            );
        }
    }

    /// D613/D616 [basic.lookup.qual]/1 + [temp.arg.nontype]: 同一份**相对限定符**书写要按
    /// **书写点那一层**取值, 而不是按实例的属主链 —— 交回的是**值**, 因为拼写补全盖不住
    /// 「模板属主与书写点不同层」那一形 (`A::Box<Shadow::v>` 写在 `D` 里, g++ 取全局 1)。
    ///
    /// D616: 链的起点是书写点的**完整词法路径**, 命名空间那一层也算一层 ——
    /// `""` (全局) 不再是「没有书写点」的哨兵, 而是一枚**真的作用域** (只查那一格)。
    #[test]
    fn d613_const_written_at_scope_answers_the_writer_not_the_owner() {
        const SRC: &str = "enum Shadow : int { v = 1 };\n\
             struct A { enum Shadow : int { v = 9 };\n\
             struct Inner { enum Shadow : int { v = 5 };\n\
             template <int V> struct Box { static const int got = V; }; };\n\
             template <int V> struct Box { static const int got = V; };\n\
             int g () { return (int) Inner::Box<Shadow::v>::got; } };\n\
             struct D { struct Shadow { int v; }; int h () { return (int) Shadow::v; } };\n\
             struct T { struct Node { int p; }; template <class N> struct Ptr { }; };\n\
             namespace n { enum Shadow : int { v = 3 };\n\
             struct E { int q () { return (int) Shadow::v; } }; }\n";
        let mut p = crate::cpp::parser::CppParser::new(SRC.as_bytes(), "unit.cpp");
        let decls = p
            .parse_top_level()
            .expect("D613: 遮蔽形成员枚必须 parse 通过");
        let reg = crate::cpp::native::collect_templates(&decls);
        assert_eq!(
            reg.const_written_at_scope("A", "Shadow::v"),
            Some(9),
            "D613: `A` 里写的 `Shadow::v` = 9 (遮蔽按书写点那一层解)"
        );
        assert_eq!(
            reg.const_written_at_scope("A::Inner", "Shadow::v"),
            Some(5),
            "D613: `Inner` 里写的同一串 = 5, 与外层互不串味"
        );
        assert_eq!(
            reg.const_written_at_scope("D", "Shadow::v"),
            Some(1),
            "D613: `D` 的体里没有那枚成员枚 ⇒ 沿词法外层走到**全局**那一层, 答案 1。\n\
             这一格钉的就是夹具里 `qualified_from_other_scope` 那一行 (`A::Box<Shadow::v>` 写在 `D`,\n\
             g++ 取 1 而 `D611` 的属主链回退取 9) —— 拼写补全在这里帮不上忙, 只有当场折成值才行"
        );
        // 属主与书写点不同层: 从 `D` 出发问 `A::Shadow::v` 是**限定书写**, 不是相对拼写 ⇒ 不动。
        assert_eq!(
            reg.const_written_at_scope("D", "A::Shadow::v"),
            None,
            "D613: 书写给出多段时不许拿书写点的链重解 (`D208` 同一条护栏)"
        );
        // D616: 全局是**真的作用域** (只查那一格), 不再表示「书写点未知」。
        assert_eq!(
            reg.const_written_at_scope("", "Shadow::v"),
            Some(1),
            "D616: 全局书写点的链只有全局那一格 (原来那枚『空 = 不答』的哨兵随走查带名命空间而作废)"
        );
        assert_eq!(
            reg.const_written_at_scope("n", "Shadow::v"),
            Some(3),
            "D616: 命名空间里的书写点从那一层起算 (`n::Shadow` 遮蔽全局)"
        );
        assert_eq!(
            reg.const_written_at_scope("n::E", "Shadow::v"),
            Some(3),
            "D616: 类体里的书写点经词法外层够得着所属命名空间"
        );
        let code = include_str!("template.rs")
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or("");
        assert_eq!(
            code.matches("fn const_written_at_scope(").count(),
            1,
            "D613: 书写点取值只许一座问答"
        );
    }

    /// D612 第二半 [basic.link]/4 + D268 的同一座 (`canonical_name`) 反过来用:
    /// **声明侧也会丢前缀**。`template <> struct ns::tr<ns::X> {…}` 这类限定头特化
    /// 登记的键是末段裸名 `tr` (D204 的落地形态), 于是本站把使用点从裸名改成书写形态
    /// 的 `ns::tr` 之后两侧对不上 —— 实测回归: `undeclared tpl static access: f`。
    /// 补的那一问必须有两条闸: 书写的前缀得在同名声明的前缀集合里 (`ns` 由前置声明记着),
    /// 且表里确有一条不带前缀的登记 —— 两闸都在才退末段键, 缺一律原样 (不猜)。
    #[test]
    fn d612_written_qualifier_falls_back_to_a_bare_declaration_key_only_when_that_scope_is_recorded(
    ) {
        let src = "namespace ns { struct X { int p; };\n\
             template <typename T> struct tr; }\n\
             template <> struct ns::tr<ns::X> { static int f(const ns::X &c); };\n";
        let mut p = crate::cpp::parser::CppParser::new(src.as_bytes(), "unit.cpp");
        let decls = p
            .parse_top_level()
            .expect("D612: 限定头特化必须 parse 通过");
        let reg = crate::cpp::native::collect_templates(&decls);
        // 书写形态的使用点 = 声明侧那条裸键 (两侧都由这一座归一)。
        assert_eq!(
            reg.canonical_name("ns::tr"),
            "tr",
            "D612: 声明侧丢了 `ns` 段时, 书写名的归一必须补回来 (少这一问就是本站改出的回归)"
        );
        // 裸名使用点同一条身份, 实例名两侧一字不差 ([temp.type]/1)。
        assert_eq!(
            reg.declared_instance_name("tr", &[MangleType::Class("ns::X".to_string())]),
            reg.declared_instance_name("ns::tr", &[MangleType::Class("ns::X".to_string())]),
            "D612: 两种书写必须是同一枚实体"
        );
        // 反面 ①: 书写的前缀**不在**声明前缀集合里 ⇒ 不猜 (D612 之前语法层把整段抹掉,
        // 于是这形什么都能猜到; 现在它必须硬着失败)。
        assert_eq!(
            reg.canonical_name("zzz::tr"),
            "zzz::tr",
            "D612: 拼错的限定名不许折到裸键上 (那一段没有声明侧记录)"
        );
        // 反面 ②: 表里那条**带前缀**的登记不能被裸名那一问抢走 (D268 的两实体判据原样)。
        let two = "namespace a { template <typename T> struct it; }\n\
             namespace b { template <typename T> struct it; }\n";
        let mut p = crate::cpp::parser::CppParser::new(two.as_bytes(), "unit.cpp");
        let reg2 = crate::cpp::native::collect_templates(
            &p.parse_top_level()
                .expect("D612: 两枚同名前置声明必须 parse 通过"),
        );
        assert_eq!(reg2.canonical_name("a::it"), "a::it");
        assert_eq!(reg2.canonical_name("b::it"), "b::it");
        assert_ne!(
            reg2.declared_instance_name("a::it", &[MangleType::Int]),
            reg2.declared_instance_name("b::it", &[MangleType::Int]),
            "D612: 两枚声明身份仍必须两枚实体 (补的那一问不许把 D268 那一族并掉)"
        );
        // 形状件: 这一问只在 `canonical_name` 一座里, 且裸登记表只有一座判据。
        let code = include_str!("template.rs")
            .split("\n#[cfg(test)]\nmod tests")
            .next()
            .unwrap_or("");
        assert_eq!(
            code.matches("fn has_bare_declaration(").count(),
            1,
            "D612: 「表里有没有不带前缀的这条登记」只许有一座"
        );
        assert_eq!(
            code.matches("self.has_bare_declaration(").count(),
            1,
            "D612: 这一问只服务 `canonical_name` 一处; 第二处调用点就是绕开归一"
        );
    }

    /// D122 的行为件 + 形状件：类模板里的**成员类模板**实例化之后必须带着**自己的**嵌套实例名，
    /// 于是限定链 `X<a>::Y<b>::type` 找得到它。修前内层类继承外层的实例名，链上那一格
    /// 「按短名」与「按嵌套实例名」两种写法都对不上，`traits<int>::init_cast<char>::type`
    /// 整条折不动（语料那一形 = `gcc/poly-int.h:471-472`，generator 榜首 13 枚 TU 的首错）。
    /// 形状件钉的是 D115 那条老规矩：**一张表三处一起动** —— 改名、替换表、访问表键都从
    /// `nested` 那一份来，成员模板不许在别处另拼第二份嵌套名。
    #[test]
    fn d122_member_class_template_keeps_its_own_nested_name() {
        let src = include_str!("template.rs");
        let mut reg = d208_reg(
            "template<typename C> struct traits {\n\
             template<typename Arg> struct init_cast { using type = C; };\n};\n",
        );
        // 链的解析只认「已经产出过的实例类」(`instance_class_of` 查 `inst_cache`)，
        // 编译器里那一枚实例是类型路径顺手产出的，单件里要自己先落一次。
        reg.instantiate_class("traits", &[MangleType::Int])
            .expect("D122: `traits<int>` 必须产得出实例");
        let chain = |link_args: Vec<MangleType>| {
            reg.resolve_type_chain(
                "traits",
                &[MangleType::Int],
                &[
                    TplSegment::with_args("init_cast", link_args),
                    TplSegment::new("type"),
                ],
            )
        };
        assert_eq!(
            chain(vec![MangleType::Char]),
            Some(MangleType::Int),
            "D122: `traits<int>::init_cast<char>::type` 必须折成 `int`"
        );
        // 同一枚链接**不带实参** (`init_cast::type`) 在 g++ 里本身就是非法书写
        // (`init_cast` 是成员模板, 不吃实参就得写 `template` 消歧且仍不完整) ——
        // 注册表这一层如实交回 `None`, 不在这里猜。
        assert_eq!(chain(vec![]), None, "D122: 成员模板链接不给实参表时不许折成任何类型");
        assert_eq!(
            reg.resolve_type_chain(
                "traits",
                &[MangleType::Int],
                &[
                    TplSegment::with_args("nosuch", vec![MangleType::Char]),
                    TplSegment::new("type"),
                ],
            ),
            None,
            "D122: 链上没有 `nosuch<char>` 这一格时必须如实折不动"
        );
        // 形状面: 嵌套名只在建表那一处拼 (改名 / 替换表 / 访问表键三处都从同一份 `nested` 来)。
        let subst = src
            .split("fn substitute_decl")
            .nth(1)
            .and_then(|s| s.split("/// 实例化入口: 替换模板体内所有类型形参").next())
            .expect("D122: 找不到 substitute_decl 的身体");
        assert_eq!(
            subst.matches("nested_instance_name(").count(),
            1,
            "D122: 嵌套实例名只许在建表那一处拼, 实得 {}",
            subst.matches("nested_instance_name(").count()
        );
        assert_eq!(
            subst.matches("let nested: Vec<(String, String)> =").count(),
            1,
            "D122: 改名表只许有一份"
        );
        assert!(
            subst.contains("nested_rename_of(&inner.name).or(class_rename)"),
            "D122: 成员模板那条臂必须从同一张表取改名"
        );
    }

    /// D480 的行为件：候选**可行之后**还要问「谁更特殊」。catch-all
    /// `template<typename... Cs> C (const Cs &...)` 的包能接住任何东西，于是它对
    /// `[tag, int]` 也「推导成功」；按注册顺序取第一枚时它常常正是**先**登记的那一枚，
    /// 而语料那一族的体又叫 `(tag (), cs...)` —— 每轮把 tag 再加回实参表，链没有基例
    /// （实测一枚宿主独占 1152 条 `ctorinst`、实参表长到 7600+，60 s 不收敛）。
    /// 两格各锁一种坏形状：归属本身、以及**声明顺序翻转不许改变归属**。
    #[test]
    fn d480_a_concrete_tag_parameter_outranks_the_catch_all_pack() {
        let leading_concrete_tag = |reg: &TemplateRegistry, idx: usize| -> Option<String> {
            let CppDecl::Ctor { params, .. } = &reg.templates[idx].decl else {
                return None;
            };
            let names = &reg.templates[idx].param_names;
            params
                .iter()
                .map(|(_, p)| p)
                .find(|p| {
                    !matches!(p, MangleType::VariadicPack(_)) && !type_mentions_name(p, names)
                })
                .map(|p| format!("{p:?}"))
        };
        let ask = |reg: &TemplateRegistry| {
            let (i, _) = reg
                .deduce_for_ctor("A", &[MangleType::Class("tag".to_string()), MangleType::Int])
                .expect("两枚候选都可行，必须有落点");
            leading_concrete_tag(reg, i)
        };
        let pack_first = d208_reg(
            "struct tag { int v; };\n\
             struct A {\n\
             template<typename... Cs> A (const Cs &...cs) {}\n\
             template<typename C0, typename... Cs> A (tag, const C0 &c0, const Cs &...cs) {}\n};\n",
        );
        let tag_first = d208_reg(
            "struct tag { int v; };\n\
             struct A {\n\
             template<typename C0, typename... Cs> A (tag, const C0 &c0, const Cs &...cs) {}\n\
             template<typename... Cs> A (const Cs &...cs) {}\n};\n",
        );
        for (reg, label) in [
            (&pack_first, "catch-all 先登记"),
            (&tag_first, "具体 tag 先登记"),
        ] {
            assert_eq!(
                ask(reg),
                Some("Class(\"tag\")".to_string()),
                "{label}: 具体 tag 那一枚必须赢过 catch-all ([over.match.best]/2 的「更特殊」)，\
                 否则委托链每轮把 tag 加回实参表，不动点没有基例"
            );
        }
        // 本站的**实测回归**那一格：构造需求表里那枚 tag 写的是 `Class("struct tag")`
        // （sema 把 elaborated-specifier 原样留在 `MangleType::Class` 里），形参写的是
        // `Class("tag")`。剥不掉那一层 ⇒ 两侧身份「查不到」⇒ 交回 `User` ⇒ catch-all 抢在
        // 具体 tag 之前 ⇒ `deleg-pack-forward` 那一形从 rc=0 翻成硬拒（`D87` 那条红线：
        // 不许把已经在编的成功换成失败）。身份换算只有一个入口 (`class_identity`)，
        // 剥前缀也只在那一个入口做。
        let elaborated = |reg: &TemplateRegistry| -> Option<String> {
            let (i, _) = reg
                .deduce_for_ctor(
                    "A",
                    &[MangleType::Class("struct tag".to_string()), MangleType::Int],
                )
                .expect("带书写前缀的 tag 实参也必须有落点");
            leading_concrete_tag(reg, i)
        };
        for (reg, label) in [
            (&pack_first, "catch-all 先登记"),
            (&tag_first, "具体 tag 先登记"),
        ] {
            assert_eq!(
                elaborated(reg),
                Some("Class(\"tag\")".to_string()),
                "{label}: 实参带着 `struct ` 书写前缀时同一枚具体 tag 仍必须赢"
            );
        }
    }

    /// D480 的形状件：「更特殊」那一问只有一个落点、一个比较符、一份具体性真源。
    ///
    /// 针脚各对着一种会复发的坏形状：比较符若退成 `>`，同分候选就变成「取最后登记的那枚」
    /// （静默改选）；具体性若另拼一套判据，`ctor_concrete_params_accept`（筛子）与这一问
    /// （排序）就会对「什么算具体形参」给出两个答案；落点若散到调用侧，选中的特化与物化的
    /// 实体就再次分叉。
    #[test]
    fn d480_the_specialization_question_has_one_site_one_comparator_one_specificity_source() {
        let src = include_str!("template.rs");
        let deduce = src
            .split("fn deduce_for_ctor")
            .nth(1)
            .and_then(|s| s.split("fn ctor_concrete_serves").next())
            .expect("D480: 找不到候选环的身体");
        let serves = src
            .split("fn ctor_concrete_serves")
            .nth(1)
            .and_then(|s| s.split("fn concrete_param_serves").next())
            .expect("D480: 找不到逐形参那一圈的身体");
        let serves_body = serves
            .rsplit("fn ctor_concrete_serves")
            .next()
            .expect("D480: 找不到那一圈的身体起点");
        let concrete = src
            .split(concat!("fn concrete_", "param_serves"))
            .nth(1)
            .and_then(|s| s.split("fn class_identity").next())
            .expect("D480: 找不到具体性那一份真源的身体");
        let identity = src
            .split("fn class_identity")
            .nth(1)
            .and_then(|s| s.split("fn derives_from").next())
            .expect("D480: 找不到类身份那一份真源的身体");
        for (what, text, needle, want) in [
            ("候选环只问一次具体性", deduce, "self.ctor_concrete_serves(", 1),
            ("候选环不许自己数形参", deduce, "params.iter()", 0),
            ("候选环不许自己判类型", deduce, "class_identity(", 0),
            ("那一圈只问一次具体性判据", serves_body, "self.concrete_param_serves(", 1),
            ("那一圈只认包停一次", serves_body, "VariadicPack", 1),
            ("依赖形参让给推导, 只问一次", serves_body, "type_mentions_name(", 1),
            ("不可行只许在还有别的候选时请出", serves_body, "ConcreteServe::None if ask", 1),
            ("具体性不自己折别名", concrete, "fold_class_alias(", 0),
            ("具体性不拼名字判据", concrete, "starts_with(", 0),
            ("具体性不另写整型族判据", concrete, "rank_param_arg", 0),
            ("剥书写前缀只在身份换算那一个入口", identity, "elaborated_tag_name(", 1),
            ("具体性那一圈不许自己剥前缀", concrete, "elaborated_tag_name(", 0),
            ("基类那一圈也不许自己剥前缀", serves, "elaborated_tag_name(", 0),
        ] {
            let got = text.matches(needle).count();
            assert_eq!(got, want, "D480: {what} 应恰好 {want} 处, 实得 {got}");
        }
        // 排序的两档必须**分开**消费: 都拒 = D497 那格换红, 都放行 = D480 那格没有基例。
        for what in [
            concat!("fn ctor_concrete_", "serves("),
            concat!("fn concrete_", "param_serves("),
            concat!("enum Concrete", "Serve {"),
        ] {
            let got = src.matches(what).count();
            assert_eq!(got, 1, "D480: {what} 只许有一处定义, 实得 {got}");
        }
    }

    /// D495 的形状件: 那一问只有**一个落点、一条开火闸、一份类身份真源**。
    ///
    /// 每根针脚对着一种会复发的坏形状: 落点若散到调用侧 (`resolve_ctor_symbol` 的宽容档),
    /// 实体早就只物化了一枚, 决议再严也只能选错的那一枚 (`D482` 那条账的真正根);
    /// 开火闸若退成恒真, 单候选 TU 的「class ← 标量」那一格立刻换红;
    /// 类身份若另拼一份字符串比较, `full` 与 `ns::full` 与实例摊平名就会各说各话。
    #[test]
    fn d495_the_candidate_question_has_one_site_one_gate_one_identity_source() {
        let src = include_str!("template.rs");
        let deduce = src
            .split("fn deduce_for_ctor")
            .nth(1)
            .and_then(|s| s.split("fn ctor_concrete_serves").next())
            .expect("D495: 找不到候选环的身体");
        let identity = src
            .split("fn class_identity")
            .nth(1)
            .and_then(|s| s.split("fn derives_from").next())
            .expect("D495: 找不到类身份那一份真源的身体");
        let derives = src
            .split("fn derives_from")
            .nth(1)
            .and_then(|s| s.split("/// M51: 是否存在某个函数/类模板注册项").next())
            .expect("D495: 找不到基类那一圈的身体");
        for (what, text, needle, want) in [
            ("候选环只问一次逐形参那一问", deduce, "self.ctor_concrete_serves(", 1),
            ("开火闸只有一个「候选不止一枚」的判据", deduce, ".len() >= 2", 1),
            ("逐形参那一圈不自己再推导", deduce, "self.deduce_args(", 1),
            ("可行性只问同一份类身份, 两侧各一次", deduce, "self.class_identity(", 0),
            ("类身份只读普通类那一张表 (限定名与裸名两个键形)", identity, "plain_classes", 2),
            ("类身份读别名那张表一次", identity, "self.type_alias(", 1),
            ("类身份读实例/嵌套类体一次", identity, "self.class_decl_of_type(", 1),
            ("类身份自己建的新表为零", identity, ".insert(", 0),
            ("基类那一圈深度由既有上界收口", derives, "MAX_FOLD_DEPTH", 1),
        ] {
            let got = text.matches(needle).count();
            assert_eq!(got, want, "D495: {what} 应恰好 {want} 处, 实得 {got}");
        }
        for what in [
            concat!("fn class_", "identity("),
            concat!("fn derives_", "from("),
        ] {
            let got = src.matches(what).count();
            assert_eq!(got, 1, "D495: {what} 只许有一处定义, 实得 {got}");
        }
    }

    /// D460: 同一类的**多条成员模板构造**必须各自有身份。
    ///
    /// 构造在注册表里共享候选名 `{class}::ctor` ([over.load] 只看「名字 + 函数类型」),
    /// 于是 `TemplateDecl::fingerprint` 把 `CppDecl::Ctor` 落进 `_ => "other"` 时,
    /// `gcc/wide-int.h:781/784` 那一形 (`generic_wide_int (const T &)` /
    /// `(const T &, unsigned int)`, 模板形参名同为 `T`) 两条重载折成**同一枚指纹**
    /// ⇒ `register` 的 `retain` 把先登记那条抹掉, 候选表永远只剩一枚
    /// (实测 `ctorapply … cands=1` 紧跟 `ctorwhy … why=deduce_none`, generator 21 枚同错)。
    ///
    /// 反向半条锁住的是**别改回来看形参名**: 类内声明与类外定义依 [temp.decls]/1.2
    /// 是同一个实体, D413 全靠「同指纹 ⇒ 后到的覆盖前到的」把带体的那份并进来。
    #[test]
    fn d460_ctor_template_arms_keep_their_own_identity() {
        let both = d208_reg(
            "struct PL {\n\
             unsigned len;\n\
             PL() : len(0) {}\n\
             template<typename T> PL(const T& x) : len(7u) {}\n\
             template<typename T> PL(const T& x, unsigned p) : len(p) {}\n\
             };\n",
        );
        assert_eq!(
            both.ctor_candidates_of("PL").len(),
            2,
            "两条成员模板构造都要进候选表: 修前第二条被当成重复登记抹掉, \
             于是 `PL a(x, 3u);` 这一格永远推不出候选"
        );
        let same_entity = d208_reg(
            "struct QL {\n\
             template<typename T> QL(const T& x) {}\n\
             template<typename T> QL(const T& y) {}\n\
             };\n",
        );
        assert_eq!(
            same_entity.ctor_candidates_of("QL").len(),
            1,
            "身份只看类型: 形参名不同、类型表相同的两条书写是同一个实体 \
             ([temp.decls]/1.2), 不许变成两条候选"
        );
    }

    fn d208_keys(v: &[MangleType]) -> Vec<String> {
        v.iter().map(type_key).collect()
    }

    /// D222 [temp.arg.explicit]/3: 显式实参表只给前缀时, 尾部形参照常从调用实参推导。
    /// GCC 的 `safe_as_a <rtx_expr_list *> (tmp)` (is-a.h, 对
    /// `template <typename T, typename U> T safe_as_a (U *p)`) 正是这一形态, 实测
    /// generator 组件 19/26 例的首错。
    #[test]
    fn d222_partial_explicit_args_deduce_the_trailing_parameter() {
        let src = "\
struct A {};
struct B : A {};
template<typename T, typename U> inline T safe_as_a (U *p) { return p; }
";
        let reg = d208_reg(src);
        let explicit = [MangleType::ptr(Box::new(MangleType::Class(
            "B".to_string(),
        )))];
        // 实参类型 = A* (推导 U = A)
        let call_arg_tys = [MangleType::ptr(Box::new(MangleType::Class(
            "A".to_string(),
        )))];
        let got = reg
            .normalize_args_partial("safe_as_a", &explicit, &call_arg_tys)
            .expect("省略可推导的尾部形参是合法写法");
        let resolved = got.1;
        assert_eq!(
            d208_keys(&resolved),
            d208_keys(&[
                MangleType::ptr(Box::new(MangleType::Class("B".to_string()))),
                MangleType::Class("A".to_string()),
            ]),
            "显式前缀必须保留、未写出的形参由实参推出: {resolved:?}"
        );
    }

    /// D222 的另一半: 显式给出的形参**同时也参与推导**, 两者不一致时 deduction fails
    /// (候选不可行), 不能静默取显式值发出一个实参表自相矛盾的实例。
    #[test]
    fn d222_explicit_arg_conflicting_with_deduction_is_not_viable() {
        let src = "\
struct A {};
struct B : A {};
template<typename T, typename U> inline T both (U *p, T q) { return q; }
";
        let reg = d208_reg(src);
        let explicit = [MangleType::ptr(Box::new(MangleType::Class(
            "B".to_string(),
        )))];
        // 第二个实参是 int, 而显式已给 T = B* -> 冲突
        let call_arg_tys = [
            MangleType::ptr(Box::new(MangleType::Class("A".to_string()))),
            MangleType::Int,
        ];
        assert!(
            reg.normalize_args_partial("both", &explicit, &call_arg_tys)
                .is_none(),
            "显式实参与推导结果冲突时必须剔除候选"
        );
    }

    /// 根因 1+2: 主模板**带体**时, 依赖默认式 `int_traits<T>::precision_type` 必须折成
    /// 「与使用点手写 `wi::VAR` 同构」的常量节点, 偏特化才会被选中 ([temp.arg.nontype]
    /// 折出的是常量身份, [temp.class.spec]/4 比的是同一份归一实参表)。
    #[test]
    fn d208_dependent_nontype_default_selects_the_partial_specialization() {
        let src = "\
namespace wi { enum pt { CONST, VAR }; template<typename T> struct int_traits { static const enum pt precision_type = VAR; }; }
template<typename T, wi::pt = wi::int_traits<T>::precision_type> struct pct { static const int rank = 1; };
template<typename T> struct pct<T, wi::VAR> { static const int rank = 7; };
";
        let mut reg = d208_reg(src);
        // 归一化必须补齐到完整元数, 且第二段是**具名常量**节点 (不是未折的子式)
        let norm = reg.normalize_template_id("pct", &[MangleType::Int]);
        assert_eq!(norm.len(), 2, "省略的默认实参必须补齐: {norm:?}");
        // D595: 这里断的是**常量身份**而不是书写形态 —— [temp.arg.nontype] 折出来的是
        // 那个常量的值, 于是 `wi::VAR` (`enum pt { CONST, VAR }` 里的 1) 折成 `n1`。
        // 修前断的是 `wi_VAR` (一个名字), 那是「没折成子式」的代理判据: 名字键只保证
        // 「两种书写互比相等」, 不保证 `pct<int,1>` 与 `pct<int>` 是同一个类 —— 而后者
        // 才是标准那句话。代理当时与本义同值 (两侧都停在名字上), 所以看不出区别。
        assert_eq!(
            d208_keys(&norm),
            vec!["int".to_string(), "n1".to_string()],
            "默认实参必须折成常量的值 (`wi::VAR` == 1); 实测修前是未折的子式 tm_int_traits_int_precision_type"
        );
        // 身份同源: 省略式与写全式必须是**同一份实参表** -> 同一个实例名 ([temp.type]/1)
        let written = reg
            .written_spec_args("pct", "int, wi::VAR")
            .expect("写全默认实参的书写必须能解析");
        assert_eq!(
            d208_keys(&norm),
            d208_keys(&written),
            "`pct<int>` 与 `pct<int, wi::VAR>` 必须是同一个特化"
        );
        // D595 新增的本义半边: **字面量书写**与默认式折出来的常量也是同一个特化。
        // 名字键做不到这一条 (`n1` vs `wi_VAR` 两个键, 两个实例名, 两份布局)。
        let literal = reg
            .written_spec_args("pct", "int, 1")
            .expect("字面量实参的书写必须能解析");
        assert_eq!(
            d208_keys(&norm),
            d208_keys(&literal),
            "D595: `pct<int>` 与 `pct<int, 1>` 必须是同一个特化 ([temp.arg.nontype])"
        );
        // 选中偏特化 (rank=7) 而不是主模板 (rank=1) —— 静默取主模板就是本墙的病灶
        for args in [norm.as_slice(), written.as_slice(), literal.as_slice()] {
            let inst = reg
                .instantiate_class("pct", args)
                .expect("pct<int> 必须实例化");
            let CppDecl::Class(c) = &inst else {
                panic!("not a class: {inst:?}");
            };
            let rank = c
                .members
                .iter()
                .find_map(|m| match m {
                    CppDecl::MemberVar { name, init, .. } if name == "rank" => init.clone(),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("实例类体里必须有 rank: {:?}", c.members));
            // `CppExpr` 只有 `Debug + Clone` (整棵表达式树刻意不派生 PartialEq:
            // 类型身份的比较真源是 `template::type_key`, 不是结构等), 所以这里按
            // 形状断言而不是 `assert_eq!` —— 后者在 `cargo test` 里根本编不过
            // (D212 之前 HEAD 的 lib test 目标就是坏的)。
            assert!(
                matches!(rank, CppExpr::IntLit(7)),
                "必须选中偏特化体 (rank=7), 实得 {:?}",
                rank
            );
        }
    }

    /// 根因 3: 主模板**只有前置声明** (D101 自指占位分支从不 `register`) 时, 元数归一
    /// 不能整段跳过 —— 从 `fwd_class_templates` 同一真源合成签名。
    #[test]
    fn d208_forward_declared_only_primary_still_normalizes_arity() {
        let src = "\
namespace wi { enum pt { CONST, VAR }; template<typename T> struct int_traits { static const enum pt precision_type = VAR; }; }
template<typename T, wi::pt = wi::int_traits<T>::precision_type> struct pct;
template<typename T> struct pct<T, wi::VAR> { static const int rank = 7; };
";
        let mut reg = d208_reg(src);
        assert!(
            reg.find("pct").is_none(),
            "前置声明的主模板按 D101 从不 register (本夹具的前提)"
        );
        let norm = reg.normalize_template_id("pct", &[MangleType::Int]);
        assert_eq!(
            d208_keys(&norm),
            vec!["int".to_string(), "n1".to_string()],
            "只有前置声明也必须补齐到完整元数 (修前这里是单段 [int]); 第二段按 D595 折成常量的值"
        );
        let inst = reg
            .instantiate_class("pct", &norm)
            .expect("偏特化体必须实例化出来 (修前是 None -> undeclared tpl static access)");
        let CppDecl::Class(c) = &inst else {
            panic!("not a class");
        };
        assert!(
            c.members
                .iter()
                .any(|m| matches!(m, CppDecl::MemberVar { name, .. } if name == "rank")),
            "偏特化体 (rank) 必须被选中, 实得 {:?}",
            c.members
        );
        // 根因 5: 实例类名查询路径与补齐同源 (少一段就查不到已登记的实例)
        let elided = reg.instance_class_name("pct", &[MangleType::Int]);
        let full = reg.instance_class_name("pct", &norm.clone());
        assert!(
            elided.is_some(),
            "`pct<int>` 的实例名必须查得到 (少一段就是 undeclared tpl static access)"
        );
        assert_eq!(elided, full, "省略式与写全式必须落到同一个实例类名 (一个类只有一个实体)");
    }

    /// 根因 2 的单点钉固: parser 的 token 拼接让模式段带空白 (`wi :: VAR`), 结构化
    /// 解析必须仍然成得出 —— 否则整条偏特化退回旧文本通道, 永不匹配。
    #[test]
    fn d208_pattern_text_with_token_spaces_still_parses_structurally() {
        let src = "\
namespace wi { enum pt { CONST, VAR }; }
template<typename T, wi::pt = wi::VAR> struct pct;
template<typename T> struct pct<T, wi::VAR> { static const int rank = 7; };
";
        let reg = d208_reg(src);
        let p = reg
            .partials
            .iter()
            .find(|p| p.name.ends_with("pct") || p.name == "pct")
            .expect("偏特化必须登记");
        assert_eq!(
            p.patterns.as_deref(),
            Some(
                &[
                    PatternArg::Formal("T".to_string()),
                    PatternArg::Concrete("wi_VAR".to_string())
                ][..]
            ),
            "带 token 空白的模式段 (`wi :: VAR`) 必须归一成结构化模式, 实得 {:?}",
            p.patterns
        );
    }

    #[test]
    fn dependent_nontype_member_name_is_not_namespace_qualified() {
        let src = "\
namespace wi {
template<bool SE, bool HDP> struct wide_int_ref_storage {};
template<typename T> struct int_traits;
template<bool SE, bool HDP>
struct int_traits<wide_int_ref_storage<SE, HDP>> {
  static const bool is_sign_extended = SE;
};
}
";
        let reg = d208_reg(src);
        let access = |member: &str, args: Vec<MangleType>| {
            MangleType::tpl_member(
                "wi::int_traits",
                vec![MangleType::Template {
                    name: "wi::wide_int_ref_storage".to_string(),
                    args,
                }],
                TplSegment::new(member),
            )
        };
        for (member, concrete) in [
            ("is_sign_extended", Some(MangleType::NonType(1))),
            ("host_dependent_precision", None),
        ] {
            let dependent = access(
                member,
                vec![
                    MangleType::Class("SE".to_string()),
                    MangleType::Class("HDP".to_string()),
                ],
            );
            let folded = reg.fold_constant(&dependent);
            assert_eq!(folded, dependent, "未绑定的非类型形参必须保持依赖式，不能改写成 wi::SE");
            assert_eq!(
                reg.fold_constant(&folded),
                folded,
                "依赖式折叠必须幂等，不能逐轮追加命名空间前缀"
            );
            if let Some(concrete) = concrete {
                assert_eq!(
                    reg.fold_constant(&access(
                        member,
                        vec![MangleType::NonType(1), MangleType::NonType(0)],
                    )),
                    concrete,
                    "已绑定的非类型实参仍须折成常量值"
                );
            }
        }
    }

    #[test]
    fn unresolved_nontype_members_cannot_materialize_classes_or_function_candidates() {
        let src = "\
namespace wi {
template<bool SE, bool HDP> struct storage {};
template<typename T> struct traits { typedef T type; static const bool flag = T::flag; };
struct concrete { static const bool flag = true; };
template<> struct traits<concrete> { static const bool flag = true; };
template<typename T> struct wrap {};
template<typename T, bool... B> struct pack {};
template<bool... B, typename T> struct tail_pack {};
template<bool B> struct holder { template<bool C> struct inner {}; };
template<bool B> struct forward_only;
template<typename T> wrap<storage<traits<T>::flag, false> > make (const T &);
}
";
        let reg = d208_reg(src);
        let unresolved = MangleType::tpl_member(
            "wi::traits",
            vec![MangleType::Class("X".to_string())],
            TplSegment::new("flag"),
        );
        assert!(!reg.template_args_are_materializable(
            "wi::storage",
            &[unresolved.clone(), MangleType::NonType(0)],
        ));
        assert!(reg.template_args_are_materializable(
            "wi::storage",
            &[MangleType::NonType(1), MangleType::NonType(0)],
        ));
        let storage = reg.find("wi::storage").expect("类模板形参元数据");
        assert!(reg
            .resolve_args(storage, &[unresolved.clone(), MangleType::NonType(0)])
            .is_none());
        assert!(reg
            .resolve_args(storage, &[MangleType::NonType(1), MangleType::NonType(0)])
            .is_some());

        let nested = MangleType::Template {
            name: "wi::storage".to_string(),
            args: vec![unresolved.clone(), MangleType::NonType(0)],
        };
        assert!(!reg.template_args_are_materializable("wi::wrap", std::slice::from_ref(&nested),));

        let dependent_type = MangleType::tpl_member(
            "wi::traits",
            vec![MangleType::Class("X".to_string())],
            TplSegment::new("type"),
        );
        assert!(reg.template_args_are_materializable("wi::wrap", &[dependent_type],));

        let make = reg.find("wi::make").expect("function template");
        assert!(!reg.signature_is_viable(make, &[MangleType::Class("X".to_string())]));
        assert!(reg.signature_is_viable(make, &[MangleType::Class("wi::concrete".to_string())]));

        let member_instance = MangleType::tpl_member(
            "wi::holder",
            vec![MangleType::NonType(1)],
            TplSegment::with_args("inner", vec![unresolved.clone()]),
        );
        assert!(!reg.template_args_are_materializable("wi::wrap", &[member_instance],));
        let valid_member_instance = MangleType::tpl_member(
            "wi::holder",
            vec![MangleType::NonType(1)],
            TplSegment::with_args("inner", vec![MangleType::NonType(1)]),
        );
        assert!(reg.template_args_are_materializable("wi::wrap", &[valid_member_instance],));

        assert!(!reg.template_args_are_materializable(
            "wi::pack",
            &[MangleType::Int, unresolved.clone(), MangleType::NonType(0),],
        ));
        assert!(!reg.template_args_are_materializable(
            "wi::pack",
            &[
                MangleType::Int,
                MangleType::VariadicPack(vec![unresolved.clone()]),
            ],
        ));
        assert!(reg.template_args_are_materializable(
            "wi::pack",
            &[
                MangleType::Int,
                MangleType::VariadicPack(vec![MangleType::NonType(1)]),
            ],
        ));
        assert!(!reg.template_args_are_materializable(
            "wi::tail_pack",
            &[unresolved, MangleType::NonType(0), MangleType::Int,],
        ));

        assert!(reg.find("wi::forward_only").is_none());
        assert!(!reg.template_args_are_materializable(
            "wi::forward_only",
            &[MangleType::tpl_member(
                "wi::traits",
                vec![MangleType::Class("X".to_string())],
                TplSegment::new("flag"),
            )],
        ));
        assert!(!reg.template_args_are_materializable("wi::forward_only", &[nested],));
    }

    #[test]
    fn member_template_materializability_uses_selected_body_bases_and_defaults() {
        let src = "\
namespace wi {
template<typename T> struct traits { static const bool flag = T::flag; };
struct concrete { static const bool flag = true; };
template<> struct traits<concrete> { static const bool flag = true; };
template<bool B> struct holder {};
template<> struct holder<true> { template<bool C> struct inner {}; };
template<bool B> struct base { template<bool C> struct inner {}; };
template<bool B> struct derived : base<true> {};
template<typename T, bool B = traits<T>::flag> struct with_default {};
template<typename T> struct wrap {};
}
";
        let mut reg = d208_reg(src);
        let unresolved = MangleType::tpl_member(
            "wi::traits",
            vec![MangleType::Class("X".to_string())],
            TplSegment::new("flag"),
        );
        let specialized = MangleType::tpl_member(
            "wi::holder",
            vec![MangleType::NonType(1)],
            TplSegment::with_args("inner", vec![unresolved.clone()]),
        );
        assert!(
            !reg.template_args_are_materializable("wi::wrap", std::slice::from_ref(&specialized),)
        );
        let valid_specialized = MangleType::tpl_member(
            "wi::holder",
            vec![MangleType::NonType(1)],
            TplSegment::with_args("inner", vec![MangleType::NonType(1)]),
        );
        assert!(reg.template_args_are_materializable("wi::wrap", &[valid_specialized],));

        let (decl, _, _) = reg.matched_class_body("wi::holder", &[MangleType::NonType(1)]);
        let CppDecl::Class(owner) = decl else {
            panic!("holder<true> 必须选中特化类体");
        };
        assert!(
            reg.member_link_instance(
                &owner,
                &TplSegment::with_args("inner", vec![unresolved.clone()]),
            )
            .is_none()
        );
        assert!(reg
            .member_link_instance(
                &owner,
                &TplSegment::with_args("inner", vec![MangleType::NonType(1)]),
            )
            .is_some());
        assert_eq!(reg.fold_constant(&specialized), specialized);

        reg.instantiate_class("wi::base", &[MangleType::NonType(1)])
            .expect("base<true> 必须先有实例类体");
        let inherited = MangleType::tpl_member(
            "wi::derived",
            vec![MangleType::NonType(1)],
            TplSegment::with_args("inner", vec![unresolved.clone()]),
        );
        assert!(!reg.template_args_are_materializable("wi::wrap", &[inherited],));
        let inherited = MangleType::tpl_member(
            "wi::derived",
            vec![MangleType::NonType(1)],
            TplSegment::with_args("inner", vec![MangleType::NonType(1)]),
        );
        assert!(reg.template_args_are_materializable("wi::wrap", &[inherited],));

        assert!(!reg.template_args_are_materializable(
            "wi::with_default",
            &[MangleType::Class("X".to_string())],
        ));
        assert!(reg.template_args_are_materializable(
            "wi::with_default",
            &[MangleType::Class("wi::concrete".to_string())],
        ));
    }

    #[test]
    fn function_signature_viability_covers_all_function_decl_kinds() {
        let src = "\
namespace wi {
template<typename T> struct traits { static const bool flag = T::flag; };
struct concrete { static const bool flag = true; };
template<> struct traits<concrete> { static const bool flag = true; };
template<bool B> struct wrap {};
struct host {
  template<typename T> wrap<traits<T>::flag> member(wrap<traits<T>::flag>);
  template<typename T> host(wrap<traits<T>::flag>);
  int plain_member(int);
  int operator()(int);
};
template<typename T> wrap<traits<T>::flag> free(wrap<traits<T>::flag>);
template<typename T> auto trailing(wrap<traits<T>::flag>) -> wrap<traits<T>::flag>;
}
";
        let mut p = crate::cpp::parser::CppParser::new(src.as_bytes(), "unit.cpp");
        let decls = p.parse_top_level().expect("签名夹具必须 parse 通过");
        let mut reg = crate::cpp::native::collect_templates(&decls);
        let host = decls
            .iter()
            .find_map(|d| match d {
                CppDecl::Namespace { name, body } if name.as_deref() == Some("wi") => {
                    body.iter().find_map(|d| match d {
                        CppDecl::Class(c) if c.name == "host" => Some(c),
                        _ => None,
                    })
                },
                _ => None,
            })
            .expect("host 类体必须保留");
        let seed = reg.find("wi::free").expect("自由函数模板").clone();
        let mut checked = 0usize;
        for member in &host.members {
            let CppDecl::Template { params, decl, .. } = member else {
                continue;
            };
            if !matches!(decl.as_ref(), CppDecl::MemberFn { .. } | CppDecl::Ctor { .. }) {
                continue;
            }
            let mut td = seed.clone();
            td.param_names = params.params.iter().map(|p| p.name.clone()).collect();
            td.defaults = params.params.iter().map(|p| p.default.clone()).collect();
            td.is_variadic_param = params.params.iter().map(|p| p.is_pack).collect();
            td.template_params = params.params.clone();
            td.decl = (**decl).clone();
            assert!(
                !reg.signature_is_viable(&td, &[MangleType::Class("X".to_string())]),
                "{:?} 的依赖非类型实参必须剔除候选",
                decl
            );
            assert!(reg.signature_is_viable(&td, &[MangleType::Class("wi::concrete".to_string())],));
            checked += 1;
        }
        assert_eq!(checked, 1, "构造模板必须覆盖");
        let dependent = MangleType::Template {
            name: "wi::wrap".to_string(),
            args: vec![MangleType::tpl_member(
                "wi::traits",
                vec![MangleType::Class("T".to_string())],
                TplSegment::new("flag"),
            )],
        };
        for member in &host.members {
            let mut decl = member.clone();
            let mut changed = false;
            match &mut decl {
                CppDecl::MemberFn { params, ret, .. } | CppDecl::OperatorFn { params, ret, .. } => {
                    *params = vec![("value".to_string(), dependent.clone())];
                    *ret = dependent.clone();
                    changed = true;
                },
                _ => {},
            }
            if !changed {
                continue;
            }
            let mut td = seed.clone();
            td.decl = decl;
            assert!(!reg.signature_is_viable(&td, &[MangleType::Class("X".to_string())]));
            assert!(reg.signature_is_viable(&td, &[MangleType::Class("wi::concrete".to_string())],));
        }
        for name in ["wi::free", "wi::trailing"] {
            let td = reg.find(name).expect("函数模板");
            assert!(!reg.signature_is_viable(td, &[MangleType::Class("X".to_string())]));
            assert!(reg.signature_is_viable(td, &[MangleType::Class("wi::concrete".to_string())],));
        }
        let idx = reg
            .templates
            .iter()
            .position(|td| td.name == "wi::free")
            .expect("free 候选下标");
        assert!(reg
            .instantiate_fn_at(idx, "wi::free", &[MangleType::Class("X".to_string())])
            .is_none());
        assert!(reg
            .instantiate_fn("wi::free", &[MangleType::Class("X".to_string())])
            .is_none());
        assert!(reg
            .instantiate_fn("wi::free", &[MangleType::Class("wi::concrete".to_string())],)
            .is_some());
    }

    #[test]
    fn materializability_depth_limit_remains_conservative() {
        use crate::cpp::mangle::NtOp;

        let src = "\
namespace wi {
template<typename T> struct traits { static const bool flag = T::flag; };
template<typename X, bool B> struct deep {};
}
";
        let reg = d208_reg(src);
        let mut nested = MangleType::tpl_member(
            "wi::traits",
            vec![MangleType::Class("X".to_string())],
            TplSegment::new("flag"),
        );
        for _ in 0..MAX_FOLD_DEPTH {
            nested = MangleType::NtExpr(NtOp::Add, vec![nested, MangleType::NonType(0)]);
        }
        assert!(!reg.template_args_are_materializable(
            "wi::deep",
            &[MangleType::Class("X".to_string()), nested],
        ));
        let mut closed = MangleType::NonType(1);
        for _ in 0..MAX_FOLD_DEPTH {
            closed = MangleType::NtExpr(NtOp::Add, vec![closed, MangleType::NonType(0)]);
        }
        assert!(reg.template_args_are_materializable("wi::deep", &[MangleType::Int, closed],));
    }

    #[test]
    fn raw_non_type_validation_accepts_qualified_constants_named_like_formals() {
        use crate::cpp::mangle::NtOp;

        let src = "\
namespace wi { enum { flag = 1 }; }
template<typename flag, bool B> struct holder {};
";
        let reg = d208_reg(src);
        let mut value = MangleType::Class("wi::flag".to_string());
        for _ in 0..MAX_FOLD_DEPTH {
            value = MangleType::NtExpr(NtOp::Add, vec![value, MangleType::NonType(0)]);
        }
        assert!(reg.template_args_are_materializable("holder", &[MangleType::Int, value],));
    }

    #[test]
    fn concrete_member_template_constant_chain_fills_defaults() {
        let src = "\
namespace wi {
template<bool B> struct holder {
  template<bool C, int N = 9> struct inner { static const int value = N; };
};
template<int N> struct wrap {};
}
";
        let reg = d208_reg(src);
        let chain = MangleType::tpl_chain(
            "wi::holder".to_string(),
            vec![MangleType::NonType(1)],
            vec![
                TplSegment::with_args("inner", vec![MangleType::NonType(1)]),
                TplSegment::new("value"),
            ],
        );
        assert_eq!(reg.fold_constant(&chain), MangleType::NonType(9));
        assert!(reg.template_args_are_materializable("wi::wrap", &[chain],));
    }

    /// 守零静默错值: 默认式折不出常量身份时**不许**凑出一个值、也不许让模式被
    /// 放宽成通配。少一段 -> 段数不符 -> 不匹配, 交回上游既有硬错路径。
    #[test]
    fn d208_unfoldable_default_never_fabricates_a_value() {
        let src = "\
template<typename T, int = Unknown::thing> struct zed { static const int rank = 1; };
template<typename T> struct zed<T, 3> { static const int rank = 7; };
";
        let reg = d208_reg(src);
        let norm = reg.normalize_template_id("zed", &[MangleType::Int]);
        assert_eq!(norm.len(), 2, "默认式存在就该补齐到完整元数");
        assert!(
            !matches!(norm[1], MangleType::NonType(_)),
            "折不出来的默认绝不能伪造成一个整数: {:?}",
            norm[1]
        );
        // 折叠身份不成立 -> 偏特化不被静默选中; 主模板 (rank=1) 也不许冒充特化体
        assert_ne!(
            d208_keys(&norm),
            vec!["int".to_string(), "n3".to_string()],
            "`zed<int,3>` 才是那个特化; 未折叠的默认不许与它同键"
        );
    }

    /// 归一化的三条下游必须**同源** (key / 特化匹配 / 实例类名), 而 `default_at` 是
    /// 唯一的默认式真源: 同一份形参表 + 同一份实参 -> 同一个补齐结果 (幂等),
    /// 否则「补齐一次算一个名字、再补齐一次算另一个名字」就是两份布局各算一遍。
    #[test]
    fn d208_normalization_is_idempotent_and_shared_by_key_and_name() {
        let src = "\
namespace wi { enum pt { CONST, VAR }; template<typename T> struct int_traits { static const enum pt precision_type = VAR; }; }
template<typename T, wi::pt = wi::int_traits<T>::precision_type> struct pct { static const int rank = 1; };
template<typename T> struct pct<T, wi::VAR> { static const int rank = 7; };
";
        let reg = d208_reg(src);
        let one = reg.normalize_template_id("pct", &[MangleType::Int]);
        let two = reg.normalize_template_id("pct", &one.clone());
        assert_eq!(d208_keys(&one), d208_keys(&two), "归一化必须幂等");
        let k1 = TemplateRegistry::key_for("pct", &one);
        let k2 = TemplateRegistry::key_for("pct", &two);
        assert_eq!(k1, k2, "实例 key 必须由同一份归一实参表算出");
        assert_eq!(
            instantiated_class_name("pct", &one),
            instantiated_class_name("pct", &two),
            "实例类名必须由同一份归一实参表算出"
        );
    }
    #[test]
    fn d602_instance_body_substitutes_the_variant_init_text() {
        let enum_of = |reg: &mut TemplateRegistry,
                       name: &str,
                       args: &[MangleType]|
         -> (String, Vec<(String, Option<String>)>) {
            let CppDecl::Class(body) = reg
                .instantiate_class(name, args)
                .unwrap_or_else(|| panic!("D602: 实例 {name} 必须能成形"))
                .clone()
            else {
                panic!("D602: 实例化的产物应是类")
            };
            body.members
                .iter()
                .find_map(|m| match m {
                    CppDecl::Enum { name, variants, .. } => Some((name.clone(), variants.clone())),
                    _ => None,
                })
                .expect("D602: 实例体里必须留着那枚成员枚举")
        };
        // 本义件①：匿名枚（旧臂走 `None => m.clone()`，整条不动的那一形）。
        let (nm, vs) = enum_of(
            &mut d208_reg(
                "template <int V> struct Box { enum { got = V, nxt }; };
",
            ),
            "Box",
            &[MangleType::NonType(7)],
        );
        // 枚的**类型名**归 `D591` 那条摊平规则管 (匿名枚在这里叫 `_anon`, 摊平后带实例前缀),
        // 本站只量初值文本, 所以不锁名字。
        let _ = nm;
        assert_eq!(
            vs.iter()
                .map(|(n, i)| (n.as_str(), i.as_deref()))
                .collect::<Vec<_>>(),
            vec![("got", Some("7")), ("nxt", None)],
            "D602: `enum {{ got = V, nxt }}` 的实例体要把 `V` 代成 `7`；无初值那一枚不许被造出初值"
        );
        // 本义件②：具名枚（旧臂走 `Some(nn)` 那一支，同样原样 clone）。
        let (_, vs) = enum_of(
            &mut d208_reg(
                "template <int V> struct Box { enum E { v = V * 2 }; };
",
            ),
            "Box",
            &[MangleType::NonType(7)],
        );
        assert_eq!(
            vs.first().and_then(|(_, i)| i.clone()).as_deref(),
            Some("7 * 2"),
            "D602: 依赖式初值逐 token 代入 (修前留 `V * 2`)"
        );
        // 消费面：代入之后，registry 侧那座只认字面量的常量表也才看得见这枚枚举常量
        // —— 这是「`Box<7>::got` 能当别处的非类型实参用」的前提。
        let CppDecl::Class(body) = d208_reg(
            "template <int V> struct Box { enum { got = V }; };
",
        )
        .instantiate_class("Box", &[MangleType::NonType(6)])
        .unwrap()
        .clone() else {
            unreachable!()
        };
        let mut consts = Vec::new();
        collect_class_consts(&body.members, &mut consts);
        assert_eq!(
            consts,
            vec![("got".to_string(), 6i64)],
            "D602: 实例体的枚量要能进 `collect_class_consts` (修前文本是裸 `V`，那座表折不出)"
        );
    }
}

// Route A - Dependent Name Resolution Tests

#[cfg(test)]
mod g14_tests {
    use super::*;
    use crate::cpp::parser::{CppExpr, TemplateParam};

    #[test]
    fn test_is_template_parameter() {
        // Verify basic parameter detection
        let params = vec![
            TemplateParam {
                template_params: None,
                name: "T".to_string(),
                default: None,
                non_type: None,
                is_pack: false,
            },
            TemplateParam {
                template_params: None,
                name: "U".to_string(),
                default: None,
                non_type: None,
                is_pack: false,
            },
        ];

        assert!(crate::cpp::parser::is_template_parameter("T", &params));
        assert!(crate::cpp::parser::is_template_parameter("U", &params));
        assert!(!crate::cpp::parser::is_template_parameter("X", &params));
        assert!(!crate::cpp::parser::is_template_parameter("int", &params));
    }

    #[test]
    fn test_dependent_expression_detection() {
        let params = vec![TemplateParam {
            template_params: None,
            name: "T".to_string(),
            default: None,
            non_type: None,
            is_pack: false,
        }];

        // Ident 'T' should be dependent
        assert!(crate::cpp::parser::is_dependent_expression(
            &CppExpr::Ident("T".to_string()),
            &params
        ));

        // Ident 'x' should NOT be dependent
        assert!(!crate::cpp::parser::is_dependent_expression(
            &CppExpr::Ident("x".to_string()),
            &params
        ));

        // Member access with dependent object
        let obj = Box::new(CppExpr::Ident("T".to_string()));
        assert!(crate::cpp::parser::is_dependent_expression(
            &CppExpr::Member(obj, "member".to_string()),
            &params
        ));
    }

    #[test]
    fn test_substitute_and_resolve_basic() {
        let mut reg = TemplateRegistry::default();

        // Create a simple template class
        let inner = CppDecl::Class(ClassDecl {
            name: "Box".to_string(),
            align: Vec::new(),
            is_struct: true,
            is_union: false,
            bases: vec![],
            member_access: vec![],
            members: vec![CppDecl::MemberVar {
                ty: MangleType::Class("T".to_string()),
                name: "payload".to_string(),
                align: Vec::new(),
                is_mutable: false,
                is_volatile: false,
                is_const: false,
                is_static: false,
                init: None,
                bit_width: None,
            }],
        });

        reg.register(
            &TemplateArgs {
                fn_param_defaults: Vec::new(),
                params: vec![TemplateParam {
                    template_params: None,
                    name: "T".to_string(),
                    default: None,
                    non_type: None,
                    is_pack: false,
                }],
            },
            &None,
            &inner,
        );

        // Instantiate with int
        let result = reg.instantiate_class("Box", &[MangleType::Int]);
        assert!(result.is_some());

        let inst = result.unwrap();
        match inst {
            CppDecl::Class(c) => {
                // Should have renamed the class
                assert_eq!(c.name, "__dcc_template_Box_int");

                // The member type should be substituted
                if let CppDecl::MemberVar { ty, .. } = &c.members[0] {
                    assert_eq!(*ty, MangleType::Int);
                } else {
                    panic!("Expected MemberVar");
                }
            },
            _ => panic!("Expected Class"),
        }
    }

    // ===== D115: 嵌套类在实例化时必须拿到**自己的**实例名 =====
    //
    // 根因: `class_rename` 只描述本次实例化的那一个类, 旧实现把它一路传进递归,
    // 于是嵌套类被改名成**与外层同名**、其成员函数 / ctor 的 `class` 字段也被记成
    // 外层类, 而体内 `he h;` 用的还是源短名 —— 实例体里残留一个从未登记的类名,
    // sema 报 `unknown class type: he` (GCC `hash-map.h:42-47` 的 `hash_entry` 一族
    // = generator 20/34 TU 首错)。

    fn d115_memberfn(class: &str, name: &str) -> CppDecl {
        CppDecl::MemberFn {
            is_pure_virtual: false,
            is_inline: false,
            class: class.to_string(),
            ret: MangleType::Int,
            name: name.to_string(),
            params: vec![],
            param_defaults: Vec::new(),
            body: CppBody {
                stmts: vec![],
                is_decl: true,
            },
            is_virtual: false,
            is_override: false,
            is_final: false,
            is_const: false,
            is_noexcept: false,
            is_volatile: false,
            is_friend: false,
            is_static: false,
        }
    }

    fn d115_membervar(ty: &str, name: &str) -> CppDecl {
        CppDecl::MemberVar {
            ty: MangleType::Class(ty.to_string()),
            name: name.to_string(),
            is_mutable: false,
            is_volatile: false,
            is_const: false,
            is_static: false,
            init: None,
            bit_width: None,
            align: Vec::new(),
        }
    }

    fn d115_ctor(class: &str) -> CppDecl {
        CppDecl::Ctor {
            is_ctor_template: false,
            is_defaulted: false,
            is_inline: false,
            class: class.to_string(),
            params: vec![],
            param_defaults: Vec::new(),
            inits: vec![],
            body: CppBody {
                stmts: vec![],
                is_decl: true,
            },
            is_virtual: false,
            is_explicit: false,
            is_noexcept: false,
        }
    }

    /// `template <typename T> struct mp { struct he { T v; he inner; typedef he
    /// value_type; int probe (); he (); }; he h; };` —— 一次覆盖五处必须跟着改名的
    /// 咬合点: 外层体内裸用嵌套类名 (`h`)、嵌套类体内自引用 (`inner`)、嵌套类自别名
    /// (`value_type`)、嵌套类成员函数 / ctor 的归属, 以及按成员名索引的访问表。
    fn d115_mp_source() -> CppDecl {
        let he = CppDecl::Class(ClassDecl {
            name: "he".to_string(),
            align: Vec::new(),
            is_struct: true,
            is_union: false,
            bases: vec![],
            members: vec![
                d115_membervar("T", "v"),
                d115_membervar("he", "inner"),
                CppDecl::Typedef {
                    name: "value_type".to_string(),
                    target: MangleType::Class("he".to_string()),
                    body_cv: crate::cpp::mangle::CvBits::NONE,
                },
                d115_memberfn("he", "probe"),
                d115_ctor("he"),
                CppDecl::Dtor {
                    is_pure_virtual: false,
                    is_inline: false,
                    class: "he".to_string(),
                    body: CppBody {
                        stmts: vec![],
                        is_decl: true,
                    },
                    is_virtual: false,
                    is_noexcept: false,
                    is_defaulted: false,
                },
            ],
            // ctor 的访问表键是**类名**、dtor 的键是 `~类名` (见 `member_access_key`),
            // 嵌套类那条则是源短名 "he" —— 三种键都得跟着改名。
            member_access: vec![
                ("he".to_string(), crate::cpp::parser::Access::Public),
                ("probe".to_string(), crate::cpp::parser::Access::Public),
                ("~he".to_string(), crate::cpp::parser::Access::Public),
            ],
        });
        CppDecl::Class(ClassDecl {
            name: "mp".to_string(),
            align: Vec::new(),
            is_struct: true,
            is_union: false,
            bases: vec![],
            members: vec![he, d115_membervar("he", "h"), d115_ctor("mp")],
            member_access: vec![("mp".to_string(), crate::cpp::parser::Access::Public)],
        })
    }

    fn d115_inst(arg: MangleType) -> ClassDecl {
        let mut reg = TemplateRegistry::default();
        reg.register(
            &TemplateArgs {
                fn_param_defaults: Vec::new(),
                params: vec![crate::cpp::parser::TemplateParam {
                    template_params: None,
                    name: "T".to_string(),
                    default: None,
                    non_type: None,
                    is_pack: false,
                }],
            },
            &None,
            &d115_mp_source(),
        );
        match reg.instantiate_class("mp", &[arg]).expect("instantiate") {
            CppDecl::Class(c) => c,
            _ => panic!("expected class"),
        }
    }

    /// 取实例体里第一个嵌套类 (这些夹具都只有一个)。
    fn d115_first_nested(c: &ClassDecl) -> &ClassDecl {
        c.members
            .iter()
            .find_map(|m| match m {
                CppDecl::Class(inner) => Some(inner),
                _ => None,
            })
            .expect("夹具应含一个嵌套类")
    }

    fn d115_var_ty(c: &ClassDecl, name: &str) -> MangleType {
        c.members
            .iter()
            .find_map(|m| match m {
                CppDecl::MemberVar { name: n, ty, .. } if n == name => Some(ty.clone()),
                _ => None,
            })
            .expect(name)
    }

    fn d115_typedef_target(c: &ClassDecl, name: &str) -> MangleType {
        c.members
            .iter()
            .find_map(|m| match m {
                CppDecl::Typedef {
                    name: n, target, ..
                } if n == name => Some(target.clone()),
                _ => None,
            })
            .expect(name)
    }

    fn d115_memberfn_class(c: &ClassDecl, name: &str) -> String {
        c.members
            .iter()
            .find_map(|m| match m {
                CppDecl::MemberFn { name: n, class, .. } if n == name => Some(class.clone()),
                _ => None,
            })
            .expect(name)
    }

    fn d115_ctor_class(c: &ClassDecl) -> String {
        c.members
            .iter()
            .find_map(|m| match m {
                CppDecl::Ctor { class, .. } => Some(class.clone()),
                _ => None,
            })
            .expect("ctor")
    }

    #[test]
    fn nested_instance_name_is_owner_prefixed_and_flattens_qualifiers() {
        assert_eq!(nested_instance_name("__dcc_template_mp_int", "he"), "__dcc_template_mp_int_he");
        // 递归进入嵌套类时 owner 已经是上层的摊平名, `::` 再摊平一次也不会出现
        // 第二层分隔符 -> 名字天然按实例唯一且可直接当符号用。
        assert_eq!(
            nested_instance_name("__dcc_template_box_int_iterator", "reference_pair"),
            "__dcc_template_box_int_iterator_reference_pair"
        );
        assert_eq!(nested_instance_name("X", "A::B"), "X_A_B");
    }

    /// D301: [`class_member`] 那条「按摊平名再问一次」的规则**只对实例名**生效。
    /// 判据必须与 [`instantiated_class_name`] 的前缀同源, 否则普通类里
    /// `struct Outer { struct Outer_inner {}; }` 的 `Outer::inner` 会误命中
    /// `Outer_inner` —— 那是两个不同的实体。
    #[test]
    fn instance_name_predicate_follows_the_instantiator_prefix() {
        assert!(is_instance_class_name(&instantiated_class_name(
            "table",
            &[MangleType::Int, MangleType::NonType(5)]
        )));
        assert!(is_instance_class_name(&nested_instance_name(
            "__dcc_template_table_int_n5",
            "iterator"
        )));
        // 源码里写的名字 (含嵌套类限定名) 一律不是实例名
        for src in ["table", "Outer", "Outer::inner", "std::pair"] {
            assert!(!is_instance_class_name(src), "{src} 不是实例化生成的名字");
        }
    }

    #[test]
    fn d115_nested_class_gets_its_own_instance_name_not_the_owners() {
        let c = d115_inst(MangleType::Int);
        let he = d115_first_nested(&c);
        assert_eq!(c.name, "__dcc_template_mp_int");
        // 旧实现: 嵌套类被改成与外层同名 -> 同名碰撞, 体内 `he` 再无登记。
        assert_eq!(he.name, "__dcc_template_mp_int_he");
        assert_ne!(he.name, c.name, "嵌套类不得与外层实例同名");
        // 体内旧短名的每个使用点都必须跟着改写。
        assert_eq!(
            d115_var_ty(&c, "h"),
            MangleType::Class("__dcc_template_mp_int_he".to_string()),
            "外层体内裸用嵌套类名未改写"
        );
        assert_eq!(
            d115_var_ty(he, "inner"),
            MangleType::Class("__dcc_template_mp_int_he".to_string()),
            "嵌套类体内自引用未改写"
        );
        assert_eq!(
            d115_typedef_target(he, "value_type"),
            MangleType::Class("__dcc_template_mp_int_he".to_string()),
            "嵌套类自别名目标未跟随"
        );
        // 模板形参照常代入 (改名不得顶掉既有替换关系)。
        assert_eq!(d115_var_ty(he, "v"), MangleType::Int);
        // 嵌套类的成员函数 / ctor 归属必须是**嵌套类自己**, 不得记成外层类。
        assert_eq!(d115_memberfn_class(he, "probe"), he.name);
        assert_eq!(d115_ctor_class(he), he.name);
        // 访问表按成员名索引: 嵌套类那条 (含 ctor 用的类名键、dtor 用的 `~类名` 键)
        // 必须同步, 否则可见性退回默认 (`class` 内 = private)。
        assert!(
            he.member_access
                .iter()
                .any(|(n, _)| n == "__dcc_template_mp_int_he"),
            "ctor 的访问表键未同步: {:?}",
            he.member_access
        );
        assert!(
            he.member_access
                .iter()
                .any(|(n, _)| n == "~__dcc_template_mp_int_he"),
            "dtor 的访问表键未同步: {:?}",
            he.member_access
        );
        assert!(
            !he.member_access
                .iter()
                .any(|(n, _)| n == "he" || n == "~he"),
            "访问表残留旧短名: {:?}",
            he.member_access
        );
        // 外层自身的 ctor 键 (类名) 同样必须同步到实例名。
        assert_eq!(c.member_access[0].0, "__dcc_template_mp_int");
    }

    #[test]
    fn d115_nested_class_names_are_per_instance() {
        // 两个实例的嵌套类不得共用一个名字 (否则一方覆盖另一方, 静默串值)。
        let a = d115_inst(MangleType::Int);
        let b = d115_inst(MangleType::Long);
        let (na, nb) = (d115_first_nested(&a), d115_first_nested(&b));
        assert_eq!(na.name, "__dcc_template_mp_int_he");
        assert_eq!(nb.name, "__dcc_template_mp_long_he");
        assert_ne!(na.name, nb.name);
        assert_eq!(
            d115_var_ty(&b, "h"),
            MangleType::Class("__dcc_template_mp_long_he".to_string())
        );
    }

    #[test]
    fn d115_doubly_nested_class_renames_at_every_level() {
        // `template <typename T> struct box { class iterator { class reference_pair
        // { T f; int probe (); }; reference_pair last; }; iterator m_it; };`
        // —— 修法是**递归**的, 只修直接成员会放过第二层 (`hash-map.h:251-281` 的
        // `hash_map::iterator::reference_pair` 形状)。
        let pair = CppDecl::Class(ClassDecl {
            name: "reference_pair".to_string(),
            align: Vec::new(),
            is_struct: true,
            is_union: false,
            bases: vec![],
            members: vec![
                d115_membervar("T", "f"),
                d115_memberfn("reference_pair", "probe"),
            ],
            member_access: vec![],
        });
        let it = CppDecl::Class(ClassDecl {
            name: "iterator".to_string(),
            align: Vec::new(),
            is_struct: false,
            is_union: false,
            bases: vec![],
            members: vec![pair, d115_membervar("reference_pair", "last")],
            member_access: vec![],
        });
        let outer = CppDecl::Class(ClassDecl {
            name: "box".to_string(),
            align: Vec::new(),
            is_struct: true,
            is_union: false,
            bases: vec![],
            members: vec![it, d115_membervar("iterator", "m_it")],
            member_access: vec![],
        });
        let inst = substitute_decl(
            &outer,
            &["T".to_string()],
            &[MangleType::Int],
            Some("__dcc_template_box_int"),
        );
        let c = match inst {
            CppDecl::Class(ref c) => c,
            _ => panic!("expected class"),
        };
        assert_eq!(
            d115_var_ty(c, "m_it"),
            MangleType::Class("__dcc_template_box_int_iterator".to_string()),
            "第一层旧短名未改写"
        );
        let it = d115_first_nested(c);
        assert_eq!(it.name, "__dcc_template_box_int_iterator");
        assert_eq!(
            d115_var_ty(it, "last"),
            MangleType::Class("__dcc_template_box_int_iterator_reference_pair".to_string()),
            "第二层旧短名未改写"
        );
        let pair = d115_first_nested(it);
        assert_eq!(pair.name, "__dcc_template_box_int_iterator_reference_pair");
        assert_eq!(d115_memberfn_class(pair, "probe"), pair.name, "第二层成员函数归属错到上层");
        assert_eq!(d115_var_ty(pair, "f"), MangleType::Int, "形参代入不得被改名顶掉");
    }

    #[test]
    fn d115_substitute_decl_without_class_rename_keeps_nested_names_alone() {
        // `class_rename = None` = 非模板类 / 模板**源**体: 一律不改名, 保证本站对
        // 现已正确的路径零影响 (f2 矩阵的 f2 对照组就是这一类)。
        let inst = substitute_decl(&d115_mp_source(), &["T".to_string()], &[MangleType::Int], None);
        let c = match inst {
            CppDecl::Class(ref c) => c,
            _ => panic!("expected class"),
        };
        assert_eq!(c.name, "mp");
        let he = d115_first_nested(c);
        assert_eq!(he.name, "he");
        assert_eq!(d115_var_ty(c, "h"), MangleType::Class("he".to_string()));
        assert_eq!(d115_var_ty(he, "v"), MangleType::Int);
        assert_eq!(d115_ctor_class(he), "he");
        assert_eq!(he.member_access[0].0, "he");
        assert_eq!(he.member_access[2].0, "~he");
        assert_eq!(c.member_access[0].0, "mp");
    }

    #[test]
    fn d115_nested_rename_never_overwrites_an_existing_param_binding() {
        // 源短名已被模板形参占用时 (`template <typename he> struct mp { struct he {};
        // he h; }`), **整条**改名一起放弃: 嵌套类名 / 体内旧名归属 / 访问表键都留着
        // 源短名 —— 只挡住替换表而其余三处照改, 就是半改半不改的不一致态 (f9 M1)。
        // 注: 这类输入本身非法 (GCC 15.3 直接报 `declaration of 'struct Box<X>::X'
        // shadows template parameter`, 实测 `.work_tmp/d115/r1_param_shadow.cpp`),
        // 本站只是不给它留半态; 已有绑定 (`he` -> 模板实参) 一律不得被顶掉。
        let inst = substitute_decl(
            &d115_mp_source(),
            &["T".to_string(), "he".to_string()],
            &[MangleType::Int, MangleType::Class("Foreign".to_string())],
            Some("__dcc_template_mp_int"),
        );
        let c = match inst {
            CppDecl::Class(ref c) => c,
            _ => panic!("expected class"),
        };
        let he = d115_first_nested(c);
        assert_eq!(he.name, "he", "被占用的短名不该只把嵌套类改掉");
        assert_eq!(d115_ctor_class(he), "he", "被占用时成员归属该整条留着源短名");
        assert_eq!(he.member_access[0].0, "he", "被占用时访问表键不该单方面改名");
        assert_eq!(
            d115_var_ty(c, "h"),
            MangleType::Class("Foreign".to_string()),
            "已占用的短名被静默覆盖"
        );
    }

    /// 一个只带名字的空壳嵌套类 (供多条目 `nested` 表的夹具用)。
    fn d115_nested_stub(name: &str) -> CppDecl {
        CppDecl::Class(ClassDecl {
            name: name.to_string(),
            align: Vec::new(),
            is_struct: true,
            is_union: false,
            bases: vec![],
            members: vec![d115_memberfn(name, "probe")],
            member_access: vec![(name.to_string(), crate::cpp::parser::Access::Public)],
        })
    }

    #[test]
    fn d115_two_nested_classes_in_one_instance_get_distinct_names() {
        // `nested` 表的多条目路径: 同一外层里两个不同名嵌套类必须各自拿到自己的实例名,
        // 且后一条绑定不得踩到前一条 (体内旧名 / 访问表键都要按位对应)。
        let src = CppDecl::Class(ClassDecl {
            name: "mp".to_string(),
            align: Vec::new(),
            is_struct: true,
            is_union: false,
            bases: vec![],
            members: vec![
                d115_nested_stub("he"),
                d115_membervar("he", "a"),
                d115_nested_stub("ho"),
                d115_membervar("ho", "b"),
            ],
            member_access: vec![
                ("he".to_string(), crate::cpp::parser::Access::Public),
                ("ho".to_string(), crate::cpp::parser::Access::Public),
            ],
        });
        let inst = substitute_decl(
            &src,
            &["T".to_string()],
            &[MangleType::Int],
            Some("__dcc_template_mp_int"),
        );
        let c = match inst {
            CppDecl::Class(ref c) => c,
            _ => panic!("expected class"),
        };
        let names: Vec<String> = c
            .members
            .iter()
            .filter_map(|m| match m {
                CppDecl::Class(inner) => Some(inner.name.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            names,
            vec!["__dcc_template_mp_int_he", "__dcc_template_mp_int_ho"],
            "多嵌套类的实例名互相踩了"
        );
        assert_eq!(d115_var_ty(c, "a"), MangleType::Class("__dcc_template_mp_int_he".to_string()));
        assert_eq!(d115_var_ty(c, "b"), MangleType::Class("__dcc_template_mp_int_ho".to_string()));
        assert_eq!(c.member_access[0].0, "__dcc_template_mp_int_he");
        assert_eq!(c.member_access[1].0, "__dcc_template_mp_int_ho");
    }

    #[test]
    fn test_dependent_nested_type_pattern() {
        // Test pattern similar to std::reverse_iterator::difference_type
        // template<typename _Iterator>
        // class reverse_iterator { typedef typename _Iterator::difference_type diff; };

        let mut reg = TemplateRegistry::default();

        // Simulate nested type pattern: _Iterator::difference_type
        let inner = CppDecl::Class(ClassDecl {
            name: "reverse_iterator".to_string(),
            align: Vec::new(),
            is_struct: true,
            is_union: false,
            bases: vec![],
            member_access: vec![],
            members: vec![CppDecl::Typedef {
                target: MangleType::tpl_member(
                    "_Iterator",
                    vec![],
                    crate::cpp::mangle::TplSegment::new("difference_type"),
                ),
                name: "difference_type".to_string(),
                body_cv: crate::cpp::mangle::CvBits::NONE,
            }],
        });

        reg.register(
            &TemplateArgs {
                fn_param_defaults: Vec::new(),
                params: vec![TemplateParam {
                    template_params: None,
                    name: "_Iterator".to_string(),
                    default: None,
                    non_type: None,
                    is_pack: false,
                }],
            },
            &None,
            &inner,
        );

        // Instantiate with vector<int>::iterator-like type
        let iterator_type = MangleType::Template {
            name: "vector".to_string(),
            args: vec![MangleType::Int],
        };

        let result =
            reg.instantiate_class("reverse_iterator", std::slice::from_ref(&iterator_type));
        assert!(result.is_some());

        let inst = result.unwrap();
        match inst {
            CppDecl::Class(c) => {
                // Check that typedef was instantiated
                for member in &c.members {
                    if let CppDecl::Typedef { target, .. } = member {
                        // The target should still be TplMember pattern (text substitution doesn't fully resolve)
                        match target {
                            MangleType::TplMember {
                                name: _name, tail, ..
                            } => {
                                // Name stays as template param name (_Iterator), but type args would be substituted
                                // For this test, we just verify it's still a TplMember after instantiation
                                assert_eq!(
                                    tail.last().map(|s| s.name.as_str()),
                                    Some("difference_type")
                                );
                            },
                            _ => panic!("Expected TplMember after instantiation, got {:?}", target),
                        }
                    }
                }
            },
            _ => panic!("Expected Class"),
        }
    }

    #[test]
    fn test_instantiation_context_binding() {
        use crate::cpp::sema::InstantiationContext;

        let mut ctx = InstantiationContext::new();

        // Bind template parameter T to int (base type, no members)
        ctx.bind("T".to_string(), MangleType::Int);
        // Bind Container to vector<double> (has nested types)
        ctx.bind(
            "Container".to_string(),
            MangleType::Template {
                name: "vector".to_string(),
                args: vec![MangleType::Double],
            },
        );

        // Lookup on base type should return None (int has no members)
        assert!(ctx.lookup_dependent_member("T", "anything").is_none());

        // Lookup on template type should return Some
        assert!(ctx
            .lookup_dependent_member("Container", "iterator")
            .is_some());

        // Non-existent parameter should return None
        assert!(ctx.lookup_dependent_member("X", "anything").is_none());
    }
}

// 模板模板参数实例化逻辑

/// D440: [`subst_template_head`] 的 bindings 版 —— 同一条判据, 同一个「不代入实例类名」
/// 的上界 (见该函数的文档: 注入类名也算一枚形参, 但它以**类型**身份出现, 不是模板)。
fn head_from_bindings(
    name: &str,
    bindings: &std::collections::HashMap<String, MangleType>,
) -> Option<String> {
    match bindings.get(name)? {
        MangleType::Class(bn) if !is_instance_class_name(bn) => Some(bn.clone()),
        MangleType::Template { name: bn, .. } => Some(bn.clone()),
        _ => None,
    }
}

/// 替换类型中的模板模板参数引用
fn substitute_template_refs_in_type(
    ty: &MangleType,
    bindings: &std::collections::HashMap<String, MangleType>,
) -> MangleType {
    match ty {
        // 检查是否是模板模板参数引用
        MangleType::Class(name) => {
            if let Some(bound) = bindings.get(name) {
                return bound.clone();
            }
            ty.clone()
        },

        // D87: 模板参数替换保持所指 cv。
        MangleType::Pointer { to_cv, to: inner } => {
            MangleType::ptr_cv(*to_cv, Box::new(substitute_template_refs_in_type(inner, bindings)))
        },
        MangleType::Reference { to_cv, to: inner } => {
            MangleType::lref_cv(*to_cv, Box::new(substitute_template_refs_in_type(inner, bindings)))
        },
        // D311: 同一口径 —— 这一层丢了就把实例化出来的 `T&&` 静默降级成 `T&`。
        MangleType::RvalueReference { to_cv, to: inner } => {
            MangleType::rref_cv(*to_cv, Box::new(substitute_template_refs_in_type(inner, bindings)))
        },
        MangleType::Array(inner, size) => {
            MangleType::Array(Box::new(substitute_template_refs_in_type(inner, bindings)), *size)
        },
        MangleType::ArrayDyn(inner, sz) => MangleType::ArrayDyn(
            Box::new(substitute_template_refs_in_type(inner, bindings)),
            sz.clone(),
        ),

        MangleType::Template { name, args } => {
            let new_args: Vec<MangleType> = args
                .iter()
                .map(|a| substitute_template_refs_in_type(a, bindings))
                .collect();
            // D440: 与 `substitute_type_ex` 同一判据 —— 名位上的模板模板形参
            // 也走 bindings 代入 (`A<T>` 的 `A` 绑到 `alloc` 时得到 `alloc<int>`)。
            let head = head_from_bindings(name, bindings).unwrap_or_else(|| name.clone());
            MangleType::Template {
                name: head,
                args: new_args,
            }
        },

        MangleType::TplMember { name, args, tail } => {
            let new_args: Vec<MangleType> = args
                .iter()
                .map(|a| substitute_template_refs_in_type(a, bindings))
                .collect();
            // D440: 头段同 `Template` 臂 (`A<T>::type` 的 `A`)。
            let head = head_from_bindings(name, bindings).unwrap_or_else(|| name.clone());
            // D212: 链上每个链接的实参表都要代入, 漏一段就是「第 3 段以后
            // 的依赖名永远替换不掉」。
            let new_tail: Vec<TplSegment> = tail
                .iter()
                .map(|l| {
                    TplSegment::with_args(
                        l.name.clone(),
                        l.args
                            .iter()
                            .map(|a| substitute_template_refs_in_type(a, bindings))
                            .collect(),
                    )
                })
                .collect();
            MangleType::tpl_chain(head, new_args, new_tail)
        },
        // [temp.dep.constexpr]: 依赖非类型子式的操作数递归代入
        MangleType::NtExpr(op, operands) => MangleType::NtExpr(
            *op,
            operands
                .iter()
                .map(|a| substitute_template_refs_in_type(a, bindings))
                .collect(),
        ),
        // D105: 函数类型的 ret 与 params 都递归代入模板模板参数替换（与
        // `substitute_type_ex` 同口径），保证函数类型在一元替换遍历里被完整覆盖。
        MangleType::Function { ret, params: fp } => MangleType::Function {
            ret: Box::new(substitute_template_refs_in_type(ret, bindings)),
            params: fp
                .iter()
                .map(|p| substitute_template_refs_in_type(p, bindings))
                .collect(),
        },

        _ => ty.clone(),
    }
}

/// 替换声明中的模板模板参数引用（简化版本）
fn substitute_template_refs_in_decl(
    decl: &CppDecl,
    bindings: &std::collections::HashMap<String, MangleType>,
) -> CppDecl {
    // 先执行普通的类型参数替换
    let substituted = substitute_decl(decl, &[], &[], None);

    // 然后对关键成员进行模板模板参数替换
    match &substituted {
        CppDecl::Class(c) => {
            // 递归替换类成员中的模板模板参数
            let new_members: Vec<CppDecl> = c
                .members
                .iter()
                .map(|m| match m {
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
                        ty: substitute_template_refs_in_type(ty, bindings),
                        name: name.clone(),
                        is_mutable: *is_mutable,
                        is_volatile: *is_volatile,
                        is_const: *is_const,
                        is_static: *is_static,
                        init: init.clone(),
                        // 位宽原样透传: 模板模板参数替换只动类型。
                        bit_width: bit_width.clone(),
                        // D256: `alignas` 的类型实参同属类型位, 一起替换。
                        align: align
                            .iter()
                            .map(|a| match a {
                                crate::cpp::parser::AlignSpec::Type(t) => {
                                    crate::cpp::parser::AlignSpec::Type(
                                        substitute_template_refs_in_type(t, bindings),
                                    )
                                },
                                other => other.clone(),
                            })
                            .collect(),
                    },
                    _ => m.clone(),
                })
                .collect();

            CppDecl::Class(ClassDecl {
                name: c.name.clone(),
                align: Vec::new(),
                is_struct: c.is_struct,
                is_union: c.is_union,
                bases: c.bases.clone(),
                member_access: c.member_access.clone(),
                members: new_members,
            })
        },
        _ => substituted,
    }
}

/// 增强版的 instantiate_decl，支持模板模板参数替换
pub fn instantiate_decl_with_template_params(
    decl: &CppDecl,
    params: &[String],
    args: &[MangleType],
    class_rename: Option<&str>,
    primary_params: &[crate::cpp::parser::TemplateParam],
) -> CppDecl {
    // Step 1: 构建普通参数和模板模板参数的绑定
    let mut bindings = std::collections::HashMap::new();
    for (i, param_name) in params.iter().enumerate() {
        if let Some(arg) = args.get(i) {
            bindings.insert(param_name.clone(), arg.clone());
        }
    }

    // Step 2: 识别模板模板参数并添加到绑定中
    for (i, param_name) in params.iter().enumerate() {
        if let Some(primary_param) = primary_params.get(i) {
            if let Some(_arity) = primary_param.template_params {
                if let Some(arg) = args.get(i) {
                    bindings.insert(param_name.clone(), arg.clone());
                }
            }
        }
    }

    // Step 3: 先执行普通替换，再执行模板模板参数的特殊替换
    let substituted = substitute_decl(decl, params, args, class_rename);
    substitute_template_refs_in_decl(&substituted, &bindings)
}

// concept / requires / SFINAE 候选集语义回归测试

#[cfg(test)]
mod m51_tests {
    use super::*;

    /// 造一个自由函数模板体 (只用于注册候选, 不要求可执行)
    fn fn_tpl(name: &str, params: Vec<(String, MangleType)>, ret: MangleType) -> CppDecl {
        CppDecl::FreeFn {
            is_inline: false,
            is_static: false,
            ret,
            name: name.to_string(),
            params,
            param_defaults: Vec::new(),
            body: CppBody {
                stmts: vec![CppStmt::Return(Some(CppExpr::IntLit(0)))],
                is_decl: false,
            },
            is_noexcept: false,
            trailing_ret_type: None,
            is_const: false,
            is_volatile: false,
            alias_name: None,
            is_weak: false,
        }
    }

    /// 造 `template <typename A, typename B = ..., ...>` 形参表
    fn tparams(names: &[&str], defaults: &[Option<MangleType>]) -> TemplateArgs {
        TemplateArgs {
            fn_param_defaults: Vec::new(),
            params: names
                .iter()
                .enumerate()
                .map(|(i, n)| crate::cpp::parser::TemplateParam {
                    template_params: None,
                    name: (*n).to_string(),
                    default: defaults.get(i).cloned().flatten(),
                    non_type: None,
                    is_pack: false,
                })
                .collect(),
        }
    }

    #[test]
    fn concept_ref_expansion_slices_at_angle_bracket() {
        // `Small<T>`: 名字占 5 个字符. 旧实现按 `start + 1..end` 取实参,
        // 会切出 `mall<T`, 概念形参被绑成垃圾, 展开结果整个失真.
        let mut reg = TemplateRegistry::default();
        reg.register_concept("Small", &["T".to_string()], "sizeof(T) <= 4");
        let expanded = reg.expand_concept_refs("Small<T>");
        assert!(!expanded.contains("mall"), "实参切片错位: {expanded}");
        assert!(expanded.contains("sizeof"), "概念体未被代入: {expanded}");
        let mut ctx = SfinaeCtx::new();
        ctx.bind("T".to_string(), "int".to_string());
        assert_eq!(reg.evaluate_constraint("Small<T>", &ctx), Some(true));
        ctx.bind("T".to_string(), "long long".to_string());
        assert_eq!(reg.evaluate_constraint("Small<T>", &ctx), Some(false));
    }

    #[test]
    fn multi_param_concept_binds_all_params() {
        // 形参不只一个、且不叫 T 的概念: 逐个按名字绑定, 不与外层形参串味
        let mut reg = TemplateRegistry::default();
        reg.register_concept("SameAs", &["A".to_string(), "B".to_string()], "is_same<A, B>::value");
        let mut ctx = SfinaeCtx::new();
        ctx.bind("T".to_string(), "int".to_string());
        assert_eq!(reg.evaluate_constraint("SameAs<T, int>", &ctx), Some(true));
        ctx.bind("T".to_string(), "long".to_string());
        assert_eq!(reg.evaluate_constraint("SameAs<T, int>", &ctx), Some(false));
    }

    #[test]
    fn overloaded_candidates_keep_their_index() {
        // `requires` 版 + 无约束版同名重载: 推导必须返回**候选下标**,
        // 否则两个不同函数会共用一个实例化缓存键 / 一个 C 符号.
        let mut reg = TemplateRegistry::default();
        reg.register_concept("Small", &["T".to_string()], "sizeof(T) <= 4");
        let one = tparams(&["T"], &[]);
        reg.register(
            &one,
            &Some("Small<T>".to_string()),
            &fn_tpl(
                "tag",
                vec![("x".to_string(), MangleType::Class("T".to_string()))],
                MangleType::Int,
            ),
        );
        reg.register(
            &one,
            &None,
            &fn_tpl(
                "tag",
                vec![("y".to_string(), MangleType::Class("T".to_string()))],
                MangleType::Int,
            ),
        );
        assert_eq!(reg.candidates_named("tag").len(), 2);
        // int 满足 Small → 候选 0; long long 不满足 → 静默换下一个 → 候选 1
        let hit = reg.deduce_for_call("tag", &[MangleType::Int]).expect("int");
        assert_eq!(hit.0, 0);
        let hit2 = reg
            .deduce_for_call("tag", &[MangleType::LongLong])
            .expect("long long");
        assert_eq!(hit2.0, 1);
        // 名字+实参相同、候选不同 → 缓存键必须不同
        assert_ne!(
            TemplateRegistry::fn_inst_key(0, "tag", &[MangleType::Int]),
            TemplateRegistry::fn_inst_key(1, "tag", &[MangleType::Int])
        );
    }

    #[test]
    fn anonymous_default_param_is_filled_by_resolution() {
        // `template <typename T, typename = void> int sfinae_anon(T)`
        let mut reg = TemplateRegistry::default();
        let args = tparams(&["T", ""], &[None, Some(MangleType::Void)]);
        reg.register(
            &args,
            &None,
            &fn_tpl(
                "sfinae_anon",
                vec![("x".to_string(), MangleType::Class("T".to_string()))],
                MangleType::Int,
            ),
        );
        let (idx, resolved) = reg
            .normalize_args("sfinae_anon", &[MangleType::Int])
            .expect("匿名默认形参应被填充");
        assert_eq!(idx, 0);
        assert_eq!(resolved.len(), 2);
        assert_eq!(resolved[0], MangleType::Int);
        assert_eq!(resolved[1], MangleType::Void);
    }

    #[test]
    fn no_match_diagnostic_is_gated_on_function_templates() {
        let mut reg = TemplateRegistry::default();
        let one = tparams(&["T"], &[]);
        reg.register(&one, &None, &fn_tpl("pick", vec![], MangleType::Int));
        assert!(reg.only_fn_templates_named("pick"));
        assert!(!reg.only_fn_templates_named("nowhere"));
        // 类模板同名时, 调用位置是临时量构造而不是函数调用 → 不得报"无匹配函数"
        reg.register(
            &one,
            &None,
            &CppDecl::Class(ClassDecl {
                name: "pick".to_string(),
                align: Vec::new(),
                is_struct: true,
                is_union: false,
                bases: vec![],
                member_access: vec![],
                members: vec![],
            }),
        );
        assert!(!reg.only_fn_templates_named("pick"));
    }

    #[test]
    fn injected_class_names_covers_qualified_and_short() {
        assert_eq!(injected_class_names("Box"), vec!["Box".to_string()]);
        let names = injected_class_names("std::vector");
        assert_eq!(names, vec!["std::vector".to_string(), "vector".to_string()]);
    }
}

// 模板迁入 sema 辅助函数

/// 缓存键 `class:<name><arg0,arg1,...>` 编码。
///
/// 与 `instantiated_class_name` 的命名规则保持一致, 只是在前面加 `class:` 前缀
/// 区分函数实例化缓存 (`fn:<name>` 前缀, 见 `type_key_for_template_fn`)。
pub fn type_key_for_template(name: &str, args: &[MangleType]) -> String {
    format!("class:{}", instantiated_class_name(name, args))
}

/// 缓存键 `fn:<name>(arg0,arg1,...)` 编码。
pub fn type_key_for_template_fn(name: &str, args: &[MangleType]) -> String {
    let mut s = format!("fn:{}(", name);
    for (i, a) in args.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&type_key(a));
    }
    s.push(')');
    s
}

/// 函数模板实例的 linkage 名 (`__dcc_template_fn_<name>_<arg-key>`)。
pub fn instantiated_fn_name(name: &str, args: &[MangleType]) -> String {
    let mut s = format!("__dcc_template_fn_{}", name);
    for a in args {
        s.push('_');
        s.push_str(&type_key(a));
    }
    s
}

/// 函数模板单态化后的 C 名字: `identity<int>` → `__dcc_tplfn_identity_<cand>_int`。
///
/// 必须带重载候选下标 `cand`: 同名同实参的两个候选 (带 `requires` 的那枚与
/// 不带的) 推导结果完全一样, 不带下标会让它们撞同一个符号, 重载选择结果错。
/// `name` 是**规范名** (可能带命名空间), 而 C 标识符里不能有 `::` —— 展平规则与
/// [`instantiated_class_name`] 一致。
///
/// 这份拼法是**唯一真源**: native 改写调用点 ([`crate::cpp::native`] 的
/// `folded_fn_inst_c_name`) 与 sema 在脱糖点消费实例时都用它。
pub fn fn_instance_c_name(name: &str, cand: usize, args: &[MangleType]) -> String {
    let keys: Vec<String> = args.iter().map(type_key).collect();
    let flat = name.replace("::", "_");
    format!("__dcc_tplfn_{}_{}_{}", flat, cand, keys.join("_"))
}

/// 偏特化 pattern 特异性评分。
///
/// 返回值约定: 精确模式 (字面量匹配) = 3, 指针剥皮 (`T*`) = 2, 通配 = 1。
/// 与 [temp.spec.partial.match]/[temp.spec.partial.order] 同构。
pub fn score_partial_pattern(pattern_text: &str) -> usize {
    let p = pattern_text.trim();
    if p.is_empty() {
        return 1;
    }
    // 精确非类型实参 (`conditional<false, T, F>` 的 `false`)。数字判定走真源,
    // 否则 `Tpl<0x1F>` 这种精确字面量模式会被当成通配（打分 1）而误选部分特化。
    if matches!(p, "true" | "false")
        || crate::cpp::const_text::parse_integer_literal_text(p).is_some()
    {
        return 3;
    }
    // 指针剥皮 (`T*`)
    if p.ends_with('*') && !p.contains(',') {
        return 2;
    }
    // 通配 (`T`)
    1
}

/// 把 `CxxType` 序列降级为 `MangleType` 序列 (用于函数模板实参推导)。
///
/// 失败的元素用 `MangleType::Class("<unknown>")` 占位, 保持 arity 一致, 让
/// 上游 `deduce_args` 仍能跑 ([temp.deduct]/8 的"全部静默移出"语义)。
///
/// 只覆盖 `CxxType` 的部分真实 variant: 内置类型 / Pointer / Reference / Array /
/// Class; Function / MemberPointer / Dependent / Alias / Enum 走 `__unknown__`。
pub fn cxx_type_to_mangle(ty: &crate::cpp::sema::CxxType) -> MangleType {
    use crate::cpp::sema::{CxxType, IntKind};
    match ty {
        CxxType::Void => MangleType::Void,
        CxxType::Bool => MangleType::Bool,
        // D64: 反向桥必须逐拼写对齐, 否则同一个类型过一趟桥就换了身份
        // (`unsigned char` 会落到 `Int`, `long long` 落到 `Long`)。两张桥的
        // 覆盖面以下面这张表为准。
        CxxType::Integer { kind, .. } => match kind {
            IntKind::Char => MangleType::Char,
            IntKind::SChar => MangleType::Schar,
            IntKind::UChar => MangleType::Uchar,
            IntKind::Short => MangleType::Short,
            IntKind::UShort => MangleType::Ushort,
            IntKind::Int => MangleType::Int,
            IntKind::UInt => MangleType::Uint,
            IntKind::Long => MangleType::Long,
            IntKind::ULong => MangleType::Ulong,
            IntKind::LongLong => MangleType::LongLong,
            IntKind::ULongLong => MangleType::UlongLong,
            IntKind::Int128 => MangleType::Int128,
            IntKind::UInt128 => MangleType::UInt128,
        },
        CxxType::Wchar => MangleType::Wchar,
        CxxType::Char16 => MangleType::Char16,
        CxxType::Char32 => MangleType::Char32,
        CxxType::Float { bits: 32 } => MangleType::Float,
        CxxType::Float { bits: 64 } => MangleType::Double,
        CxxType::Float { .. } => MangleType::Double,
        // D87: 反向桥 (CxxType -> MangleType) 也得把所指 cv 带上, 否则同一个
        // 类型过一趟桥就换了身份 (模板实参键 / 重载名都按它比)。
        CxxType::Pointer { to_cv, to: t } => {
            MangleType::ptr_cv(*to_cv, Box::new(cxx_type_to_mangle(t)))
        },
        CxxType::LValueRef { to_cv, to: t } | CxxType::RValueRef { to_cv, to: t } => {
            MangleType::lref_cv(*to_cv, Box::new(cxx_type_to_mangle(t)))
        },
        CxxType::Array { cv, to, len } => {
            // [dcl.array]/1: 元素 cv 放回元素的 `Qualified`, 反向桥不丢身份。
            let inner = cxx_type_to_mangle(to);
            let elem = if cv.is_none() {
                inner
            } else {
                MangleType::Qualified {
                    cv: *cv,
                    to: Box::new(inner),
                }
            };
            MangleType::Array(Box::new(elem), len.unwrap_or(0))
        },
        CxxType::Class(cid) => MangleType::Class(format!("cls_{}", cid.0)),
        // `...` 有自己的 Itanium 码 (`z`); 落到兼底分支会被当成一个名字为
        // `__unknown__` 的**类类型**, 变参函数的链接名因此错编。
        CxxType::Ellipsis => MangleType::Ellipsis,
        _ => MangleType::Class("__unknown__".to_string()),
    }
}

/// 将 `MangleType` 序列化为可读文本 (供 requires/concept 体引用)。
///
/// 与 `type_key` 不同, 这里输出的是 C++ 风格的类型名 (含 `*`/`&`/`<>` 等标点),
/// 让 `evaluate_constraint` 内部表达式解析时能匹配源程序中的字面量。
pub fn mangle_type_to_text(ty: &MangleType) -> String {
    match ty {
        MangleType::Void => "void".into(),
        MangleType::Bool => "bool".into(),
        MangleType::Char => "char".into(),
        MangleType::Schar => "signed char".into(),
        MangleType::Uchar => "unsigned char".into(),
        MangleType::Short => "short".into(),
        MangleType::Ushort => "unsigned short".into(),
        MangleType::Int => "int".into(),
        MangleType::Uint => "unsigned int".into(),
        MangleType::Long => "long".into(),
        MangleType::Ulong => "unsigned long".into(),
        MangleType::LongLong => "long long".into(),
        MangleType::UlongLong => "unsigned long long".into(),
        MangleType::Int128 => "__int128".into(),
        MangleType::UInt128 => "unsigned __int128".into(),
        MangleType::Complex(t) => format!("_Complex {}", mangle_type_to_text(t)),
        MangleType::Wchar => "wchar_t".into(),
        MangleType::Char16 => "char16_t".into(),
        MangleType::Char32 => "char32_t".into(),
        MangleType::NullPtr => "std::nullptr_t".into(),
        MangleType::Float => "float".into(),
        MangleType::Double => "double".into(),
        MangleType::LongDouble => "long double".into(),
        // D203/D259: 指针所指的 cv 必须写回 (`const void*` 不能是 `void*`): 否则
        // `mem-stats.h` 的 `reverse_mem_map_t = hash_map<const void*, …>` 展开成
        // `new` 的 type-id 拼写时被剥成 `void*`, 与真正登记的 `const void*` 实例
        // 对不上 ⇒ `unknown type name: hash_map<void*, …>`。这里复用 `Qualified`
        // 同款的 cv 前缀 (`to_cv` 是所指类型的 cv, 即 `const void*` 的 `const`)。
        MangleType::Pointer { to_cv, to: t } => {
            let inner = mangle_type_to_text(t);
            if to_cv.is_const || to_cv.is_volatile {
                let mut q = String::new();
                if to_cv.is_const {
                    q.push_str("const ");
                }
                if to_cv.is_volatile {
                    q.push_str("volatile ");
                }
                format!("{}{}*", q, inner)
            } else {
                format!("{}*", inner)
            }
        },
        // D317: 源码风格的顶层 cv 拼写 (`const int` / `volatile int`) —— 这份文本是
        // 偏特化模式与诊断的解析输入, cv 必须写回去, 否则 `const int` 与 `int` 在
        // 模式侧又塌成一个。
        MangleType::Qualified { cv, to: t } => {
            let mut q = String::new();
            if cv.is_const {
                q.push_str("const ");
            }
            if cv.is_volatile {
                q.push_str("volatile ");
            }
            format!("{}{}", q, mangle_type_to_text(t))
        },
        MangleType::Reference { to: t, .. } => format!("{}&", mangle_type_to_text(t)),
        // D311: 文本形态也要区分 —— 这份文本既是偏特化 `PatternArg` 的**解析输入**
        // (`parse_pattern_arg` 按尾部 `&&` / `&` 选模式形状), 也是实例名/诊断的原料。
        // 打成 `T&` 会让 `vector<T&&>` 的偏特化模式与 `vector<T&>` 撞成同一个键。
        MangleType::RvalueReference { to: t, .. } => format!("{}&&", mangle_type_to_text(t)),
        MangleType::Array(t, _) => format!("{}[]", mangle_type_to_text(t)),
        MangleType::ArrayDyn(t, _) => format!("{}[]", mangle_type_to_text(t)),
        // D310: 还原成源码里那个 decltype-specifier 的写法 —— 留住的正是操作数原文,
        // 所以这里能给出忠实拼写, 不必猜一个近似类型名。
        MangleType::DecltypeOf(d) => format!("decltype({})", d.text),
        MangleType::Class(n) => n.clone(),
        MangleType::Template { name, args } => {
            let mut s = format!("{}<", name);
            for (i, a) in args.iter().enumerate() {
                if i > 0 {
                    s.push_str(", ");
                }
                s.push_str(&mangle_type_to_text(a));
            }
            s.push('>');
            s
        },
        MangleType::TplMember { name, args, tail } => {
            // D212: 逐链接拼回源码形态 `head<args>::l1[a1]::l2[a2]…`
            let mut s = format!("{}<", name);
            for (i, a) in args.iter().enumerate() {
                if i > 0 {
                    s.push_str(", ");
                }
                s.push_str(&mangle_type_to_text(a));
            }
            s.push('>');
            for link in tail {
                // `head<args>::l1::l2` —— 头段的 `>` 已经写过一次, 这里只接 `::`。
                // 从前写成 `">::"`, 于是每条链的文本都多一个 `>`; 诊断里看着只是
                // 碍眼, 但 `PlacementNew.ty` 的合同是**可回读的源码拼写**
                // (`sema::type_name_to_cxx_type` 会把它当类型名重新解析), 多出来的
                // `>` 会把一条合法拼写变成解析不了的 `poly_result<A,B>>::cast`。
                s.push_str("::");
                s.push_str(&link.name);
                if !link.args.is_empty() {
                    s.push('<');
                    for (i, a) in link.args.iter().enumerate() {
                        if i > 0 {
                            s.push_str(", ");
                        }
                        s.push_str(&mangle_type_to_text(a));
                    }
                    s.push('>');
                }
            }
            s
        },
        MangleType::NtExpr(op, operands) => {
            let mut s = op.key().to_string();
            s.push('<');
            for (i, a) in operands.iter().enumerate() {
                if i > 0 {
                    s.push_str(", ");
                }
                s.push_str(&mangle_type_to_text(a));
            }
            s.push('>');
            s
        },
        MangleType::VariadicPack(items) => {
            let mut s = String::new();
            for (i, a) in items.iter().enumerate() {
                if i > 0 {
                    s.push_str(", ");
                }
                s.push_str(&mangle_type_to_text(a));
            }
            s
        },
        MangleType::Function { ret, params } => {
            let mut s = format!("{}(", mangle_type_to_text(ret));
            for (i, a) in params.iter().enumerate() {
                if i > 0 {
                    s.push_str(", ");
                }
                s.push_str(&mangle_type_to_text(a));
            }
            s.push(')');
            s
        },
        MangleType::Ellipsis => "...".into(),
        // D215: 成员指针的**源码形态** (诊断与 typedef 名用)。写成 C++ 合法的
        // `D C::*` / `R (C::*)(A...) cv`, 与解析器接受的写法同形 —— 反过来
        // (`C::*D`) 会把一段真实源码渲染成读不懂的文本。
        MangleType::MemberPointer {
            class,
            pointee,
            fn_cv,
        } => {
            let cv = match (fn_cv.is_const, fn_cv.is_volatile) {
                (true, true) => " const volatile",
                (true, false) => " const",
                (false, true) => " volatile",
                (false, false) => "",
            };
            match &**pointee {
                MangleType::Function { ret, params } => {
                    let mut s = mangle_type_to_text(ret);
                    s.push_str(" (");
                    s.push_str(&mangle_type_to_text(class));
                    s.push_str("::*)(");
                    for (i, p) in params.iter().enumerate() {
                        if i > 0 {
                            s.push_str(", ");
                        }
                        s.push_str(&mangle_type_to_text(p));
                    }
                    s.push(')');
                    s.push_str(cv);
                    s
                },
                other => {
                    let mut s = mangle_type_to_text(other);
                    s.push(' ');
                    s.push_str(&mangle_type_to_text(class));
                    s.push_str("::*");
                    s
                },
            }
        },
        MangleType::MemberPtrConst {
            class,
            member,
            pointee,
            ..
        } => {
            // `&C::m`; 签名已知时带上参数表, 让重载成员在文本里也可辨
            // (文本渲染进诊断与符号别名, 不该把两个 `f` 写成同一个)。
            let sig = match pointee.as_deref() {
                Some(MangleType::Function { params, .. }) if !params.is_empty() => {
                    let mut s = String::new();
                    for (i, p) in params.iter().enumerate() {
                        if i > 0 {
                            s.push_str(", ");
                        }
                        s.push_str(&mangle_type_to_text(p));
                    }
                    format!("({})", s)
                },
                _ => String::new(),
            };
            format!("&{}::{}{}", mangle_type_to_text(class), member, sig)
        },
        MangleType::Auto => "auto".into(),
        MangleType::DecltypeAuto => "decltype(auto)".into(),
        MangleType::NonType(n) => n.to_string(),
        MangleType::TemplateParam(sym) => format!("tplparam_{}", sym.0),
    }
}

#[cfg(test)]
/// D576 形状件: 模式文本里那一层 cv **归哪一层**。
///
/// 这不是「认得 const 这个词」这么简单 —— `const T*` 与 `T* const` 是两个不同的模式
/// (前者限定所指、后者限定指针自身), g++ 对 `Q<const int*>` 选 `T*` 那一支、对
/// `Q<int* const>` 选 `const T` 那一支 (实测)。所以判据必须是**层位**, 而不是
/// 「这一段里出现过 const」。指针/引用后缀先剥 (它是最外层), cv 才在剩下的那一层被剥,
/// 这个次序就是本件钉住的东西。
mod d577_pattern_cv_tests {
    use super::{parse_pattern_arg, split_pattern_top_cv, PatternArg};
    use crate::cpp::mangle::CvBits;

    fn params() -> Vec<String> {
        vec!["T".to_string()]
    }

    fn cv(bit: CvBits, inner: PatternArg) -> PatternArg {
        PatternArg::Cv {
            cv: bit,
            to: Box::new(inner),
        }
    }

    #[test]
    fn d577_pattern_cv_lands_on_the_layer_the_spelling_names() {
        let p = params();
        let formal = || PatternArg::Formal("T".to_string());
        // 前置与后置两种拼法同一层 ([dcl.type.cv]/1)。
        assert_eq!(parse_pattern_arg("const T", &p), Some(cv(CvBits::CONST, formal())));
        assert_eq!(parse_pattern_arg("T const", &p), Some(cv(CvBits::CONST, formal())));
        // 重复关键字合并进**同一格**, 不套两层 (与 `MangleType::qualified` 的幂等同口径)。
        assert_eq!(
            parse_pattern_arg("const volatile T", &p),
            Some(cv(
                CvBits {
                    is_const: true,
                    is_volatile: true
                },
                formal()
            ))
        );
        // `const T*`: const 属于所指 —— 先剥 `*`, 递归层才看见 const。
        assert_eq!(
            parse_pattern_arg("const T*", &p),
            Some(PatternArg::Ptr(Box::new(cv(CvBits::CONST, formal()))))
        );
        // `T * const`: const 属于指针自身 —— 外层就是 Cv, 里层才是 Ptr。
        assert_eq!(
            parse_pattern_arg("T * const", &p),
            Some(cv(CvBits::CONST, PatternArg::Ptr(Box::new(formal()))))
        );
        // 无限定模式不许平白多出一层。
        assert_eq!(parse_pattern_arg("T*", &p), Some(PatternArg::Ptr(Box::new(formal()))));
        assert_eq!(parse_pattern_arg("T", &p), Some(formal()));
    }

    #[test]
    fn d577_top_cv_split_leaves_non_cv_text_alone() {
        // 「const」必须是独立一枚 token: 名字里带 const 的模式段不许被剥
        // (`myconst` 是一枚形参/类名), 也不许把内置多词类型拆坏。
        for (src, want) in [
            ("myconst", "myconst"),
            ("constant T", "constant T"),
            ("unsigned int", "unsigned int"),
            ("int", "int"),
        ] {
            let (got_cv, got_rest) = split_pattern_top_cv(src);
            assert!(got_cv.is_none(), "{src}: 不该有顶层 cv");
            assert_eq!(got_rest, want, "{src}: 剩余文本被改写了");
        }
    }

    /// D602 的**行为件**：实例体里成员枚举量的初值文本必须跟着实参代入。
    ///
    /// 走真实注册表构造（`parser -> native::collect_templates -> instantiate_class`），
    /// 因为这条墙正是「实例体成形的那一步」漏掉的：`substitute_decl` 的 `CppDecl::Enum` 臂
    /// 把 `variants` 整条 clone（匿名枚那一形更是 `None => m.clone()` 整条不动），
    /// 于是实例体里留着裸 `V`，`register_enum` 折不出 ⇒ `Box<7>::got` 静默读 0。
    /// D602：枚的 `variants` 初值是**文本**（parser 那句 `v.join(" ")`），不是 AST，
    /// 所以形参代入只能在文本位做。这一测锁的正是「文本位上代换能做多干净」的边界：
    /// **整 token 相等**才换，两处刻意不换（限定名的一段、非 `NonType` 的实参）。
    #[test]
    fn d602_variant_init_text_substitution_is_token_scoped() {
        let params =
            |names: &[&str]| -> Vec<String> { names.iter().map(|s| s.to_string()).collect() };
        let ask = |text: &str, ps: &[&str], args: &[super::MangleType]| -> String {
            let variants = vec![("x".to_string(), Some(text.to_string()))];
            super::substitute_variant_inits(&variants, &params(ps), args)
                .into_iter()
                .next()
                .and_then(|(_, init)| init)
                .expect("D602: 初值在的形代换后还得在")
        };
        let seven = || vec![super::MangleType::NonType(7)];
        // 本义面：裸形参、依赖式、隐式递增要的前一枚都按代入后的文本走。
        assert_eq!(ask("V", &["V"], &seven()), "7", "D602: 裸形参必须代入");
        assert_eq!(ask("V * 2", &["V"], &seven()), "7 * 2", "D602: 依赖式里的形参逐 token 代入");
        assert_eq!(
            ask("V + ov", &["V"], &seven()),
            "7 + ov",
            "D602: 外层枚量 `ov` 不在形参表里, 一个字都不许动 —— 它由 `register_enum` 的 `known` 解"
        );
        assert_eq!(
            ask("-3", &["V"], &[super::MangleType::NonType(-3)]),
            "-3",
            "D602: 初值本来就非依赖时文本原样 (实参用不上)"
        );
        // 反向面①：限定名的一段不是形参。`value` 既是形参名又是 `N` 的成员名 ——
        // 按子串或按「凡是这名字就换」都会把 `N :: value` 折成 `N :: 7` (g++ 读 9)。
        assert_eq!(
            ask("N :: value", &["value"], &seven()),
            "N :: value",
            "D602: 跟在 `::` 后面的名字是限定名的一段, 不参与形参代换"
        );
        assert_eq!(
            ask("value :: x", &["value"], &seven()),
            "value :: x",
            "D602: 走在 `::` 前面的名字同理 (它是限定符, 不是值)"
        );
        // 反向面②：实参不是 `NonType` ⇒ 不换。类型形参 (`Class`) 与依赖式 (`NtExpr`)
        // 都交回原样, 让 `register_enum` 走 `D598` 那句「折不出就维持旧口径」的响亮分支。
        assert_eq!(
            ask("T", &["T"], &[super::MangleType::Class("int".into())]),
            "T",
            "D602: 类型实参不是值, 不许代换"
        );
        assert_eq!(
            ask(
                "V",
                &["V"],
                &[super::MangleType::NtExpr(
                    crate::cpp::mangle::NtOp::Neg,
                    vec![]
                )]
            ),
            "V",
            "D602: 还没折出来的依赖实参不许被当成值代换"
        );
        assert_eq!(
            ask(
                "V",
                &["T", "V"],
                &[
                    super::MangleType::Class("int".into()),
                    super::MangleType::NonType(7)
                ]
            ),
            "7",
            "D602: 代换按下标取**同名那一个**形参的实参 (`V` 是第 1 枚 ⇒ 7, 不是 `T` 的 int)"
        );
        assert_eq!(
            ask(
                "T",
                &["T", "V"],
                &[
                    super::MangleType::Class("int".into()),
                    super::MangleType::NonType(7)
                ]
            ),
            "T",
            "D602: 同一张表里类型形参那一个仍不动"
        );
        // 反向面③：整 token 相等才换 —— 子串匹配会把字符字面量与带前后缀的数字读成形参。
        assert_eq!(
            ask("'V'", &["V"], &seven()),
            "'V'",
            "D602: `'V'` 是一枚字符字面量 token, 不是形参名"
        );
        assert_eq!(
            ask("0xVL", &["V"], &seven()),
            "0xVL",
            "D602: 含形参名字母的字面量不许被拆开误换"
        );
        assert_eq!(ask("VOID", &["V"], &seven()), "VOID", "D602: 子串匹配 (VOID 里含 V) 不是判据");
        // 无名初值 (`enum { a, b }`) 没有文本可换, 必须原样交回。
        let implicit = vec![("a".to_string(), None), ("b".to_string(), None)];
        let got = super::substitute_variant_inits(&implicit, &params(&["V"]), &seven());
        assert!(
            got.iter().all(|(_, init)| init.is_none()),
            "D602: 无初值的枚举量不许被造出一个初值"
        );
        // 收口面：这座代换只许在 `substitute_decl` 的枚那一臂被用一次 (第二处就是第二份真源)。
        let src = include_str!("template.rs");
        let code = src.split("\n#[cfg(test)]\nmod tests").next().unwrap_or(src);
        assert_eq!(
            code.matches("fn substitute_variant_inits(").count(),
            1,
            "D602: 枚量初值的代换只许有一座定义"
        );
        assert_eq!(
            code.matches("substitute_variant_inits(variants, &mem_params, &mem_args)")
                .count(),
            1,
            "D602: 使用点只许在实例体成形的那一臂"
        );
    }
}
