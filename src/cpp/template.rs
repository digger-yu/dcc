//! M26: C++ 模板完整单态化 (monomorphization)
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
use crate::cpp::mangle::{ArrayBound, DeferredArrayBound, MangleType, TplSegment};
use crate::cpp::parser::{
    ClassDecl, CppBody, CppDecl, CppExpr, CppStmt, DeclSpec, InitDeclarator, SizeofArg,
    TemplateArgs,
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
    let Some(gt) = close else { return (seg.trim(), None) };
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
        PatternArg::Concrete(k) => format!("concrete({k})"),
        PatternArg::Const(v) => format!("const({v})"),
        PatternArg::Spec { primary, args } => format!(
            "spec<{primary}>([{}])",
            args.iter().map(ntf_pat_key).collect::<Vec<_>>().join(",")
        ),
    }
}

/// G13: Result of template matching with priority resolution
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
    /// requires 约束文本 (M26: 实例化时求值过滤)
    pub requires: Option<String>,
    /// 模板体 (Class 或 FreeFn)
    pub decl: CppDecl,
    /// G12: 记录哪些形参是 pack
    pub is_variadic_param: Vec<bool>, // matches param_names
    /// G11: 原始模板参数定义（用于识别模板模板参数）
    pub template_params: Vec<crate::cpp::parser::TemplateParam>,
    /// D111: 函数模板声明符**形参表**中各形参的默认实参**表达式** (长度与 FreeFn.params 一致,
    /// `Some`= 已成功解析的安全叶子默认 / `None`= 无默认或不可解析)。
    /// `deduce_args` 仅在「被省略的尾部形参都是 `Some`」时才允许少实参调用, 且
    /// native 调用点会据此补齐缺省实参 (保证值正确而非静默错值); 无默认/默认不可
    /// 解析的少给实参仍维持拒绝 (与 g++ 一致)。来自 `TemplateArgs::fn_param_defaults`。
    pub fn_param_defaults: Vec<Option<CppExpr>>,
}

impl TemplateDecl {
    /// M51: 模板去重指纹: 名称 + 形参名表 + requires + 函数签名.
    /// 只在同名模板冲突时计算, 用来区分"重复 include 的同一个模板"(指纹相同,
    /// 后者覆盖) 和"同名重载模板" (指纹不同, 两个候选都保留).
    pub fn fingerprint(&self) -> String {
        let mut s = String::new();
        s.push_str(&self.name);
        s.push('|');
        s.push_str(&self.param_names.join(","));
        s.push('|');
        s.push_str(self.requires.as_deref().unwrap_or(""));
        s.push('|');
        match &self.decl {
            CppDecl::FreeFn { ret, params, .. } => {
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
            }
            _ => s.push_str(&self.fingerprint()),
        }
        s
    }
}

/// D253: 这条模板声明的函数体是否**只是声明** (无体)。非函数形态按「有体」处理,
/// 使 `deduce_for_call` 的偏好不会把类模板候选卷进来。
fn decl_body_is_decl_only(decl: &CppDecl) -> bool {
    match decl {
        CppDecl::FreeFn { body, .. } | CppDecl::MemberFn { body, .. } => body.is_decl,
        _ => false,
    }
}

/// 偏特化条目：`template <typename T> class Foo<T*> { ... }`
#[derive(Debug, Clone)]
pub struct PartialSpecEntry {
    pub name: String,
    pub param_names: Vec<String>,
    /// 特化模式，逗号分隔的多形参文本 (M23 增强)
    pub pattern_text: String,
    pub decl: CppDecl,
    /// D198: `pattern_text` 的**结构化**形态 (见 [`PatternArg`]).
    /// `Some` = 模式已完整解析, 匹配走结构化的 [`TemplateRegistry::match_pattern_arg`]
    /// (支持「模式实参本身是类模板特化」`int_traits<generic_wide_int<storage>>`,
    /// GCC `wide-int.h:1026`); `None` = 含当前解析器表达不了的语法, 退回
    /// `pattern_text` 的旧文本匹配, 行为与 D198 之前完全一致.
    pub patterns: Option<Vec<PatternArg>>,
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
    /// 具体类型模式: 存的是 [`type_key`] 形态的键 (`int` / `void` / `Foo` / `n5`)
    Concrete(String),
    /// 非类型字面量模式 (`true` / `false` / `4`)
    Const(i64),
    /// **特化模式**: 主模板 `primary` 带 `args` 个模式实参
    Spec { primary: String, args: Vec<PatternArg> },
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
        Some(&b'_') | Some(b'a'..=b'z') | Some(b'A'..=b'Z') => {
            s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b':')
        },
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
    // 指针 / 引用后缀: `T*`、`int *`、`T&`
    if let Some(rest) = s.strip_suffix('*') {
        return Some(PatternArg::Ptr(Box::new(parse_pattern_arg(rest, param_names)?)));
    }
    if let Some(rest) = s.strip_suffix('&') {
        return Some(PatternArg::Ref(Box::new(parse_pattern_arg(
            rest,
            param_names,
        )?)));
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

/// G13: 全特化条目：`template<> class Foo<void> { ... }`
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
pub struct PlainClassInfo {
    /// 类体内可折成整数的常量 (成员名 -> 值)
    consts: Vec<(String, i64)>,
    /// 基类 (类名 -> 模板实参; 非模板基类实参为空)
    bases: Vec<(String, Vec<MangleType>)>,
    /// 类体引入的**成员名** (typedef / 嵌套类 / enum 及其枚举量 / 变量 / 函数)。
    /// [temp.deduct]/8 的“依赖名是否存在”判据只看名字, 不需要代入后的类型。
    member_names: Vec<String>,
}

/// 模板注册表 + 实例化缓存
#[derive(Debug, Clone, Default)]
pub struct TemplateRegistry {
    pub templates: Vec<TemplateDecl>,
    pub partials: Vec<PartialSpecEntry>,
    /// G13: 全特化注册表
    pub full_specs: Vec<FullSpecEntry>,
    /// 实例化缓存：key = `name<arg0,arg1,...>` 编码 → 实例化结果
    pub inst_cache: std::collections::HashMap<String, CppDecl>,
    /// 实例化顺序记录 (key 列表，供 lower 按依赖序输出)
    pub inst_order: Vec<String>,
    /// M26: 概念定义注册表 (concept name -> body_text)
    pub concepts: std::collections::HashMap<String, String>,
    /// M51: 概念的形参名表 (concept name -> [T, U, ...]), 用于把概念体中的
    /// 形参正确绑定到使用点实参 (概念形参名与外层模板形参名不必一致)
    pub concept_params: std::collections::HashMap<String, Vec<String>>,
    /// M51: 模板/概念定义在顶层声明序列中的锚点 (前缀存活声明数),
    /// 实例化结果按此锚点插回定义点之后, 保持 C++ 的"定义先于使用"顺序
    pub anchors: std::collections::HashMap<String, usize>,
    /// G12/M52: 参数包摊平失败的首个原因.
    ///
    /// 必须向调用方报硬错: 不能把"摊平失败"退化成 `None` —— 那会被上游误判为
    /// "候选集为空 (SFINAE)", 把实现缺陷伪装成合法的重载决议失败.
    pub pack_expand_error: Option<String>,
    /// 普通类的编译期常量与基类链 (键为**源码书写形态**的类名, 同时登记剥掉
    /// 命名空间前缀的末段名). 见 [`PlainClassInfo`].
    pub plain_classes: std::collections::HashMap<String, PlainClassInfo>,
    /// D204: 命名空间作用域**类型名** (类 / typedef / using) 的「末段裸名 → 见过的
    /// 前缀集合」表, 口径与 [`FwdClassTemplate::prefixes`] 一致 (`""` = 全局)。
    ///
    /// 它唯一回答的问题是: 一个**裸名**类型实参 (`X`) 在本 TU 里是否只可能是
    /// 某一个类 (`ns::X`)。唯一才归一, 歧义一律不动 —— 见
    /// [`Self::canonical_type_arg_name`]。
    pub type_name_prefixes: std::collections::HashMap<String, Vec<String>>,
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
    pub instance_identity:
        std::collections::HashMap<String, (String, Vec<MangleType>)>,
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
    ) {
        self.required = required;
        self.total = total;
        // 默认实参表取最新一条前置声明 (重 include 时两条同值, 覆盖无害).
        self.defaults = defaults;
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
        MangleType::Float => "float".into(),
        MangleType::Double => "double".into(),
        MangleType::LongDouble => "ldouble".into(),
        // D276: `to_cv` 必须进身份键。D87 把 cv 加进类型模型时这里仍是 `..` 丢弃它,
        // 于是 `const S *` 与 `S *` 得到同一个 key / 同一个实例名 (实测
        // /tmp/d275/{p3,k1}.cpp: 两个不同的 C++ 类型发同一枚实例, 取值层面
        // dcc 给特化的 2 而 g++ 给主模板的 1 —— 静默错值, 红线)。
        // 编码口径由 [`CvBits::key_tag`] 独写一份; 无限定是空串, 故既有键逐字不变。
        MangleType::Pointer { to_cv, to: t } => format!("p_{}{}", to_cv.key_tag(), type_key(t)),
        MangleType::Reference { to_cv, to: t } => format!("r_{}{}", to_cv.key_tag(), type_key(t)),
        MangleType::Class(n) => n.replace("::", "_"),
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
        // G11: 模板模板参数符号
        MangleType::TemplateParam(sym) => {
            format!("tt_{}", sym.0.replace("::", "_"))
        },
        // G12: 参数包展开 - 将包内类型都转换为 key 并连接
        MangleType::VariadicPack(packed) => {
            let mut s = String::from("pack_");
            packed.iter().for_each(|t| {
                s.push('_');
                s.push_str(&type_key(t));
            });
            s
        },
        // M30.1: 非类型实参 key `n<值>` (n0/n1/n42); 偏特化 pattern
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
                s.push_str(&type_key(p));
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
            format!(
                "mp_{}{}_{}",
                fn_cv.sig_suffix(),
                type_key(class),
                type_key(pointee)
            )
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
        MangleType::TplMember { name, tail, .. } => {
            // 短名口径与 `Class(_)` 一支保持一致 (限定头名的首段)。
            let head = name.split("::").next().unwrap_or(name);
            names.iter().any(|p| p == name)
                || names.iter().any(|p| p == head)
                // D212: 链上**每一段**的实参表都要查 (`traits<C>::init_cast<T>::type`
                // 的依赖性同时来自 C 与 T), 口径由 `tpl_all_args` 这唯一入口给出。
                || ty
                    .tpl_all_args()
                    .into_iter()
                    .flatten()
                    .any(|a| rec(a))
                // 链接名本身也可能是形参 (`traits<C>::T` 里的 T)
                || tail.iter().any(|l| names.iter().any(|p| p == &l.name))
        },
        MangleType::Pointer { to, .. } | MangleType::Reference { to, .. } => rec(to),
        MangleType::Array(t, _) | MangleType::ArrayDyn(t, _) => rec(t),
        MangleType::Complex(t) => rec(t),
        MangleType::VariadicPack(p) => p.iter().any(rec),
        MangleType::Function { ret, params } => rec(ret) || params.iter().any(rec),
        MangleType::NtExpr(_, operands) => operands.iter().any(rec),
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
    // G12: Expand any variadic packs first
    let expanded_args = merge_expanded_args(args);

    // Flatten namespace qualifiers: std::vector -> std_vector
    let flat_name = name.replace("::", "_");
    let mut s = format!("{INSTANCE_NAME_PREFIX}{flat_name}");
    for a in &expanded_args {
        s.push('_');
        s.push_str(&type_key(a));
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
            CppDecl::MemberFn {
                class,
                name,
                ..
            } => {
                if class.is_empty() {
                    name.clone()
                } else {
                    format!("{}::{}", class, name)
                }
            },
            _ => return None,
        };
        // G12: Determine which params are packs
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
        })
    }

    /// G12: 检查 template 是否包含 variadic pack params
    pub fn has_variadic(&self) -> bool {
        self.templates
            .iter()
            .any(|t| t.is_variadic_param.iter().any(|&p| p))
            || self.partials.iter().any(|p| p.pattern_text.contains("..."))
    }

    /// G12: resolve args when variadic packs are involved.
    ///
    /// M52: 已废弃 —— 包形参的吃实参规则并入 `resolve_args` (真正的根因位置:
    /// 它之前无条件 `args.to_vec()` 旁路了默认实参填充与 `requires` 求值, 并以
    /// `has_variadic()` 这个**全局开关**影响所有模板, 一个变参声明就会把整仓库
    /// 的实参解析降级到那条简化路径).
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
    /// 定义时, 按形参名从 `fwd_class_templates` 把默认并回: 仅同命名空间前缀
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
        for i in 0..td.param_names.len() {
            // 定义已给出该形参默认 -> 不覆盖.
            if td.defaults.get(i).map(|d| d.is_some()).unwrap_or(false) {
                continue;
            }
            let pn = &td.param_names[i];
            if let Some((_, d)) = fwd.defaults.iter().find(|(n, _)| n == pn) {
                if let Some(slot) = td.defaults.get_mut(i) {
                    *slot = Some(d.clone());
                }
                if let Some(tp) = td.template_params.get_mut(i) {
                    if tp.default.is_none() {
                        tp.default = Some(d.clone());
                    }
                }
            }
        }
    }

    /// 注册模板声明 (重复注册同一模板: 后者覆盖, 便于 stdlib 头重复 include)
    ///
    /// M51: 只对"完全同一模板"去重 (名称 + 形参表 + requires + 函数签名),
    /// 同名但签名不同的**重载函数模板**必须共存, 否则隐式推导时只剩一个候选,
    /// 无法实现"替换失败的候选被静默剔除、其余候选仍可选中"的 SFINAE 语义.
    pub fn register(&mut self, targs: &TemplateArgs, requires: &Option<String>, decl: &CppDecl) {
        // D204: 形参名是依赖名, 实参折叠不得把它归一成某个同名命名空间类型。
        self.note_formal_names(targs.params.iter().map(|p| p.name.clone()));
        if let Some(mut td) = Self::decl_from(targs, requires, decl.clone()) {
            self.apply_fwd_defaults(&mut td);
            let fp = td.fingerprint();
            self.templates.retain(|t| t.fingerprint() != fp);
            self.templates.push(td);
        }
    }

    /// 注册模板声明, 名字按**书写形态**登记 (有前缀则存限定名)。
    ///
    /// 命名空间里的模板在 AST 里只带短名 (`namespace std { struct is_pointer }`
    /// 的类名是 `is_pointer`), 而使用点可能写 `std::is_pointer<T*>::value`, 也可能
    /// 在同一个命名空间里写短名。注册表只能有**一个**实体名: 实例类名与缓存 key
    /// 都由名字派生, 同一声明登记两份就会分裂成两个类型实体。因此这里按声明所在
    /// 命名空间登记一个规范名, 使用点再由 [`Self::canonical_name`] 归一。
    pub fn register_with_prefix(
        &mut self,
        prefix: &str,
        targs: &TemplateArgs,
        requires: &Option<String>,
        decl: &CppDecl,
    ) {
        if prefix.is_empty() {
            self.register(targs, requires, decl);
            return;
        }
        // D204: 与 `register` 同一句 —— 这条臂不走 `register`, 形参名必须自己记下。
        self.note_formal_names(targs.params.iter().map(|p| p.name.clone()));
        if let Some(mut td) = Self::decl_from(targs, requires, decl.clone()) {
            if !td.name.contains("::") {
                td.name = format!("{prefix}::{}", td.name);
            }
            self.apply_fwd_defaults(&mut td);
            let fp = td.fingerprint();
            self.templates.retain(|t| t.fingerprint() != fp);
            self.templates.push(td);
        }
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
        if self.templates.iter().any(|t| t.name == name) {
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
            _ => name.to_string(),
        }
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
        for t in &self.templates {
            if short_name(&t.name) == short {
                names.push(&t.name);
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
        self.partials.push(PartialSpecEntry {
            name,
            param_names: params.to_vec(),
            patterns,
            pattern_text,
            decl: decl.clone(),
        });
    }

    /// G13: 注册全特化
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
        self.templates.iter().find(|t| t.name == canon)
    }

    /// `name<args>` **已实例化**后的类名; 未实例化则 None.
    ///
    /// M52: 显式实参可以省略带默认值的尾部形参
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

    /// M51: 按名取**全部**候选模板 (重载集) 及其在主表中的下标;
    /// 下标是同一 name+args 不同候选的区分符 (见 `fn_inst_key`).
    ///
    /// 名字先过 [`Self::canonical_name`]: 限定名与短名两种书写必须看到同一个候选集。
    pub fn candidates_named(&self, name: &str) -> Vec<(usize, &TemplateDecl)> {
        let canon = self.canonical_name(name);
        self.templates
            .iter()
            .enumerate()
            .filter(|(_, t)| t.name == canon)
            .collect()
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
        // D253: 候选集必须收**成员函数模板**。这里原先只认 `FreeFn`, 而
        // `struct va_heap { template<typename T> static void reserve (…); }`
        // (gcc/vec.h:282) 的类内声明被登记成 `FreeFn` 形状、它的类外定义
        // (`vec.h:304`, 带体) 是 `MemberFn{class}` 形状 ⇒ 定义根本进不了候选集,
        // 推导只能命中「只有声明」那条, 产出的实例符号有引用无定义
        // (`nm`: `U __dcc_tplfn_va_heap_reserve_397_p_char`), 编译期报
        // `undeclared identifier` (generator 23/34 TU 榜首)。
        // [temp.decls]/1.2: 成员函数模板与自由函数模板一样是函数模板;
        // [over.load]: 候选身份是「名字 + 函数类型」, 与 AST 里写成 FreeFn 还是 MemberFn 无关。
        self.candidates_named(name)
            .into_iter()
            .filter(|(_, td)| matches!(td.decl, CppDecl::FreeFn { .. } | CppDecl::MemberFn { .. }))
            .collect()
    }

    /// M51: 是否存在某个函数/类模板注册表项可作为隐式推导候选
    pub fn has_template_named(&self, name: &str) -> bool {
        let canon = self.canonical_name(name);
        self.templates.iter().any(|t| t.name == canon)
    }

    /// M51: 该名字是否**只**由函数模板承载 (至少一个函数模板候选, 且无类模板同名).
    ///
    /// 用于"无匹配函数"硬报错的门控: 类模板名出现在调用位置
    /// (`std::vector<int>(other)` 这种临时量构造 / 函数式类型转换) 不是
    /// 函数调用, 按候选决议失败报错会把合法代码拒之门外.
    pub fn only_fn_templates_named(&self, name: &str) -> bool {
        let canon = self.canonical_name(name);
        let mut saw_fn = false;
        for t in &self.templates {
            if t.name != canon {
                continue;
            }
            match &t.decl {
                CppDecl::FreeFn { .. } => saw_fn = true,
                _ => return false,
            }
        }
        saw_fn
    }

    /// M51: 注册 C++20 概念 `concept C = constraint;`
    /// `params` 是包裹它的 `template <typename T, ...>` 形参名列表.
    pub fn register_concept(&mut self, name: &str, params: &[String], body: &str) {
        self.concepts.insert(name.to_string(), body.to_string());
        self.concept_params
            .insert(name.to_string(), params.to_vec());
    }

    /// M51: 记录模板/概念定义锚点 (取首次出现的顶层位置)
    pub fn set_anchor(&mut self, name: &str, anchor: usize) {
        self.anchors.entry(name.to_string()).or_insert(anchor);
    }

    /// M51: 查询定义锚点 (未登记时返回 usize::MAX, 由调用方按"追加到末尾"处理)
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

    /// M51: 展开约束文本中的概念引用 `C<args...>` → `(概念体[形参:=实参])`.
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
            // M51: 实参区间位于左尖括号与右尖括号之间, 而不是 名字起点+1 .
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

    /// M51: 求值 `requires` 约束表达式.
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

    /// 解析模板实参 (默认实参填充 + requires 约束检查)
    /// 失败返回 None (约束不满足 / 实参个数不足) → SFINAE 跳过
    pub fn resolve_args(&self, td: &TemplateDecl, args: &[MangleType]) -> Option<Vec<MangleType>> {
        // [temp.arg.nontype]: 依赖常量子式先进入解析后的实参表, 后面的默认实参
        // 填充 / requires 求值 / 实例 key 才都看到同一个值
        let args = self.fold_args(args);
        let mut resolved: Vec<MangleType> = Vec::new();
        // G12/M52: 包形参**吃掉多个实参** (`foo<int, double>` 对一个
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
                match td.defaults.first().cloned().flatten() {
                    Some(d) => resolved.push(d),
                    None => return None,
                }
            } else {
                return None; // 实参不足且无默认值
            }
        }
        if ai != args.len() {
            // 实参多于形参: 不是本模板的合法调用 (SFINAE 剔除该候选)
            return None;
        }
        let _ = td;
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
        // 从函数参数类型推导: 形参类型中出现的形参名 ← 实参类型
        let fn_params: Vec<MangleType> = match &td.decl {
            CppDecl::FreeFn { params, .. } => params.iter().map(|(_, t)| t.clone()).collect(),
            _ => return None,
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
                    .all(|d| d.is_some());
            if !defaults_ok {
                return None;
            }
        }
        // G12/M52: 形参逐个消耗实参游标; `Args... args` 形态的包形参吃掉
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
                        && matches!(td.fn_param_defaults.get(pi), Some(Some(_)));
                    if !omitted_ok {
                        return None;
                    }
                    pi += 1;
                    continue;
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
                    // G12: 包形参未被推导 = **空包** (`f()` 对 `A... a` 合法),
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

    /// M51: 显式模板实参规范化: 填充默认实参 + 求值 `requires`.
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
        self.call_candidates_named(name).into_iter().find_map(|(i, td)| {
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
    pub fn normalize_args_for_call(
        &self,
        name: &str,
        args: &[MangleType],
        arg_tys: &[Option<MangleType>],
    ) -> Option<(usize, Vec<MangleType>)> {
        self.call_candidates_named(name).into_iter().find_map(|(i, td)| {
            let r = self.resolve_args(td, args)?;
            if !self.signature_is_viable(td, &r) {
                return None;
            }
            if !self.params_accept_call_args(td, &r, arg_tys) {
                return None;
            }
            Some((i, r))
        })
    }

    /// [`Self::normalize_args_for_call`] 的形参表那一步: 把模板实参代入形参类型
    /// (真源 [`substitute_type`], 与实例化同一份), 再逐位与调用实参的类型比对。
    fn params_accept_call_args(
        &self,
        td: &TemplateDecl,
        resolved: &[MangleType],
        arg_tys: &[Option<MangleType>],
    ) -> bool {
        let params = match &td.decl {
            CppDecl::FreeFn { params, .. } => params,
            // 类模板候选不在调用点选, 交回既有路径
            _ => return true,
        };
        if arg_tys.iter().all(|t| t.is_none()) {
            return true;
        }
        // 少给的尾部实参必须都有默认 —— 这条既有守卫负责 (native 的 D111(M-1) 段),
        // 这里只按已有的实参逐位配对, 不重复判元数。
        for (i, aty) in arg_tys.iter().enumerate().take(params.len()) {
            let Some(aty) = aty else { continue };
            let pty = substitute_type(&params[i].1, &td.param_names, resolved);
            if !call_arg_compatible(&pty, aty) {
                return false;
            }
        }
        true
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
                CppDecl::FreeFn { name, .. } | CppDecl::MemberFn { name, .. } => name.clone(),
                _ => continue,
            };
            // 同一枚实例可能被多次请求 (`instantiate_class` 走缓存返回同一份 AST)。
            // 成员模板登记**必须幂等**: `register_with_prefix` 里的指纹去重会
            // `templates.retain(...)`, 一旦真删了东西, 之后所有候选下标全部错位,
            // 已发出去的 `idx` 就指向别的函数。已登记过就跳过, 不进那条路。
            let full = format!("{class_name}::{short}");
            if self.has_template_named(&full) {
                continue;
            }
            self.register_with_prefix(class_name, params, requires, decl);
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
        let mut sig: Vec<&MangleType> = Vec::new();
        match &td.decl {
            CppDecl::FreeFn { ret, params, .. } => {
                sig.push(ret);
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
            if !self.dependent_names_exist(&substituted, 0) {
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
                tail.first()
                    .map(|l| self.class_member_exists(name, args, &l.name, depth))
                    .unwrap_or(false)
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
            _ => true,
        }
    }

    /// M51: 函数模板实例的缓存 key: **必须带候选下标**.
    ///
    /// 同一名字的多个重载候选可能推出一字不差的实参表 (如
    /// `template<Small<T>> int tag(T)` 与 `template<> int tag(T)`, 两者都推
    /// 出 `T=int`), 只用 `name<args>` 做键会让第二个候选被第一个的缓存命中
    /// “冒充”, 重载选择结果错误 (g++ 交叉验证时发现).
    pub fn fn_inst_key(idx: usize, name: &str, args: &[MangleType]) -> String {
        format!("#{}:{}", idx, Self::key_for(name, args))
    }

    /// M51: 查 `name<args>` 中**已实例化过**的首个候选下标 (供后面的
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
    fn finish_inst(
        &mut self,
        mut inst: CppDecl,
        params: &[String],
        args: &[MangleType],
    ) -> CppDecl {
        if let Err(msg) = crate::cpp::pack_expand::expand_packs_in(&mut inst, params, args) {
            if self.pack_expand_error.is_none() {
                self.pack_expand_error = Some(msg);
            }
        }
        inst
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
        let folded = self.fold_args(args);
        let args = folded.as_slice();
        let td = self.templates.get(idx)?.clone();
        if td.name != name {
            return None;
        }
        let resolved = self.resolve_args(&td, args)?;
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

    /// M51: 对 `name` 的全部重载候选逐个做隐式实参推导, 返回首个成功的
    /// `(候选下标, 实参表)`.
    ///
    /// 这就是 SFINAE 的候选集语义: 某个候选推导失败 / `requires` 不满足 /
    /// 推导冲突, 都**静默**跳过 (不报硬错误), 只有全部候选都失败才返回 None.
    pub fn deduce_for_call(
        &self,
        name: &str,
        call_arg_tys: &[MangleType],
    ) -> Option<(usize, Vec<MangleType>)> {
        let found = self.call_candidates_named(name).into_iter().find_map(|(i, td)| {
            let r = self.deduce_args(td, call_arg_tys)?;
            // [temp.deduct]/8: 推导成功但签名里的依赖名代入后不存在 —— 替换
            // 失败, 该候选从候选集剔除 (下一个候选仍可能被选中)
            if !self.signature_is_viable(td, &r) {
                return None;
            }
            Some((i, r))
        })?;
        // D253: 同一个成员函数模板会以两种书写形态并存于表里 (类内 `FreeFn` 形状的声明 +
        // 类外 `MemberFn` 形状的定义), 顺序命中会挑中**只有声明**的那条, 于是实例
        // 「有引用无定义」。[temp.decls]/1.2 + [over.load] + [basic.def.odr]: 名字与函数类型
        // 相同、只有参数名/书写形态不同的两条声明是同一个实体, 定义才是可实例化形态
        // ⇒ 在同类型候选里优先取**有体**的那一条, 并对它重新推导 (参数名可能不同, 不复用
        // 声明那条的实参表)。只改选择, **不删表项**: 重载集里「只给声明」的同名候选
        // 必须继续参与决议 (上一轮把合并做进 `fingerprint` 因此误删了别的候选,
        // 实测把 `heap::reserve` 与 `wi::neg_p` 一并抹掉, 已回滚)。
        if decl_body_is_decl_only(&self.templates[found.0].decl) {
            let fp = self.templates[found.0].type_fingerprint();
            let alt = self
                .call_candidates_named(name)
                .into_iter()
                .find(|(j, td)| {
                    *j != found.0 && td.type_fingerprint() == fp && !decl_body_is_decl_only(&td.decl)
                })
                .map(|(j, _)| j);
            if let Some(j) = alt {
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
                return Some((j, found.1));
            }
        }
        Some(found)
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
    /// 形参名: 有默认那几段的名字 `note` 已记下 (`defaults` 的 first 元素); 无默认的
    /// 前 `required` 段**没有**记下, 只能从默认式里出现的形参名反推 —— 真源是 D204
    /// 的 `formal_param_names` (本 TU 全部模板形参名全集)。仅当 `required == 1` 且
    /// 默认式里**至多**提到一个这样的名字时才钉位 (提到 0 个说明默认式不依赖更早
    /// 形参, 代入就是空操作)。`required > 1` 或多名一律 `None`: 猜错槽位会把
    /// `int_traits<U>` 顶替 `int_traits<T>`, 那是静默错值, 比硬错坏得多。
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
        let mut param_names: Vec<String> = vec!["?".to_string(); n];
        let mut defaults: Vec<Option<MangleType>> = vec![None; n];
        for (j, (dn, d)) in fwd.defaults.iter().enumerate() {
            let slot = fwd.required + j;
            if slot >= n {
                return None;
            }
            param_names[slot] = dn.clone();
            defaults[slot] = Some(d.clone());
        }
        if fwd.required == 1 {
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
            is_variadic_param: vec![false; n],
            template_params: Vec::new(),
            fn_param_defaults: Vec::new(),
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

    /// G13: 实例化模板类 - 优先匹配全特化 > 偏特化 > 主模板
    pub fn instantiate_class(&mut self, name: &str, args: &[MangleType]) -> Option<CppDecl> {
        // [temp.arg.nontype]: 实参表里的依赖常量子式先折成 `NonType` 再匹配特化
        let canon = self.canonical_name(name);
        let name = canon.as_str();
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
        // First try full specialization (exact match)
        if let Some(full) = self.find_full_spec(name, args) {
            if ntf_trace_on() {
                eprintln!("[ntf]   -> FULL SPEC (specific_args=[{}])", full
                    .specific_args
                    .iter()
                    .map(type_key)
                    .collect::<Vec<_>>()
                    .join(","));
            }
            // 全特化体已具体, 无需代入形参; 但实例名仍按主模板路径的
            // `instantiated_class_name` 生成 —— 同一个 `X<int>` 在程序里只能
            // 有一个类实体, 用与主模板实例化相同的命名才不会和
            // `instance_class_name` / 引用点的名字漂移.
            let key = Self::key_for(name, args);
            if let Some(cached) = self.inst_cache.get(&key) {
                return Some(cached.clone());
            }
            let inst = self.full_class_to_decl(&full.class, &instantiated_class_name(name, args));
            if let CppDecl::Class(c) = &inst {
                self.note_instance_identity(&c.name, name, args);
            }
            self.inst_cache.insert(key.clone(), inst.clone());
            self.inst_order.push(key);
            return Some(inst);
        }

        // Try partial specialization
        if let Some((decl, param_names, bound)) = self.pick_partial(name, args) {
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
            if let Some(cached) = self.inst_cache.get(&key) {
                return Some(cached.clone());
            }
            let inst = instantiate_decl(&decl, &param_names, &bound, Some(name), args);
            let inst = self.finish_inst(inst, &param_names, &bound);
            // D198: 偏特化实例的身份仍然是 (主模板, 主模板实参) —— [temp.class.spec]
            // 里特化实例的「被特化者」是主模板的那个特化, 不是偏特化自己的形参表;
            // 记下它才能让更外层的嵌套模式 (`traits<gw<T> >`) 继续 destructuring.
            if let CppDecl::Class(c) = &inst {
                self.note_instance_identity(&c.name, name, args);
            }
            self.inst_cache.insert(key.clone(), inst.clone());
            self.inst_order.push(key);
            return Some(inst);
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
        if let Some(cached) = self.inst_cache.get(&key) {
            return Some(cached.clone());
        }
        // G11: 使用模板模板参数增强的实例化
        let primary_params = &td.template_params;
        // 类实例化必须使用实例化后的名称 (如 __dcc_template_Box_int)
        let inst_name = instantiated_class_name(name, &resolved);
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
                                init.as_ref().map(|e| format!("{:?}", e)).unwrap_or_default()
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
        let inst = self.finish_inst(inst, &td.param_names, &resolved);
        // D198: 主模板实例的身份 = (主模板注册名, 补全/折叠后的实参表), 与上面
        // `key_for(name, &resolved)` 和 `instantiated_class_name(name, &resolved)`
        // 用的是同一份 `resolved` —— 三个键必须同源, 否则嵌套模式反推出的实参与
        // 实例名对不上 (静默错值).
        self.note_instance_identity(&inst_name, name, &resolved);
        self.inst_cache.insert(key.clone(), inst.clone());
        self.inst_order.push(key);
        Some(inst)
    }

    /// 实例化模板函数 `name<args>`; 返回实例化后的 FreeFn 声明
    ///
    /// M51: 同名重载模板逐个尝试 `resolve_args` (填充默认 + 求值 requires),
    /// 某个候选替换失败时不报错, 静默尝试下一个 (SFINAE 候选集语义).
    pub fn instantiate_fn(&mut self, name: &str, args: &[MangleType]) -> Option<CppDecl> {
        let canon = self.canonical_name(name);
        let name = canon.as_str();
        let folded = self.fold_args(args);
        let args = folded.as_slice();
        let candidates: Vec<usize> = self
            .templates
            .iter()
            .enumerate()
            .filter(|(_, t)| t.name == name)
            .map(|(i, _)| i)
            .collect();
        if candidates.is_empty() {
            return None;
        }
        // 先选定能完成实参解析的那个候选 (及其解析后的实参)
        let mut chosen: Option<(usize, Vec<MangleType>)> = None;
        for &idx in &candidates {
            let td = &self.templates[idx];
            let resolved = self.resolve_args(td, args);
            if let Some(r) = resolved {
                chosen = Some((idx, r));
                break;
            }
        }
        let (idx, resolved) = chosen?;
        let key = Self::key_for(name, &resolved);
        if let Some(cached) = self.inst_cache.get(&key) {
            return Some(cached.clone());
        }
        // G11: 使用模板模板参数增强的实例化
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
            let padded: Option<PatternArg> = if matches!(d, MangleType::Auto | MangleType::DecltypeAuto) {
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
        param_names: &[String],
        bindings: &mut Vec<(String, MangleType)>,
        score: &mut usize,
    ) -> bool {
        // 绑定检查: 同形参二次出现时实参键必须一致 (M29), 否则整条模式不匹配.
        let bind = |name: &str, ty: &MangleType, bindings: &mut Vec<(String, MangleType)>| -> bool {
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
                let MangleType::Pointer { to, .. } = arg else {
                    return false;
                };
                // 与旧文本匹配同数: `T*` 这一层记 2 分, 且内层形参不再另计
                // (旧实现剥皮后不加分, 改了会动既有排序).
                *score += 2;
                if let PatternArg::Formal(name) = &**inner {
                    return bind(name, to, bindings);
                }
                self.match_pattern_arg(inner, to, param_names, bindings, score)
            },
            PatternArg::Ref(inner) => {
                let MangleType::Reference { to, .. } = arg else {
                    return false;
                };
                *score += 2;
                if let PatternArg::Formal(name) = &**inner {
                    return bind(name, to, bindings);
                }
                self.match_pattern_arg(inner, to, param_names, bindings, score)
            },
            PatternArg::Concrete(key) => {
                if type_key(arg) == *key {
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
                if self.written_const_key(arg).as_deref() == Some(key.as_str()) {
                    *score += 3;
                    return true;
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
                    if !self.match_pattern_arg(sub, actual, param_names, bindings, score) {
                        return false;
                    }
                }
                true
            },
        }
    }

    /// 选择偏特化: 若实参匹配某偏特化模式, 返回 (特化声明, 形参名, 实参)
    /// M27: 实现 GCC/Clang 风格的 specialization 排序:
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
        let filled = self.fill_default_args_for_matching(&name, &self.fold_args(args));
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
                    Some(ps) => ps
                        .iter()
                        .map(ntf_pat_key)
                        .collect::<Vec<_>>()
                        .join(","),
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
        // M30.1: 每个候选记录其形参绑定 (形参名 → 实参类型),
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
                // D2xx: 模式侧同样可能省略带默认的尾部实参 (`template <class T>
                // struct X<T>` 实为 `X<T, int>`) —— 实参侧已按 [temp.arg]/9 归一到
                // 完整元数, 模式侧必须用**同一个真源**补齐, 否则两边段数永远差一。
                let pats_owned = self.pad_pattern_args(name, pats);
                let pats = pats_owned.as_slice();
                if pats.len() == args.len() {
                    let mut sbindings: Vec<(String, MangleType)> = Vec::new();
                    let mut sscore = 0usize;
                    let mut sok = true;
                    for (pt, aty) in pats.iter().zip(args.iter()) {
                        if !self.match_pattern_arg(
                            pt,
                            aty,
                            &p.param_names,
                            &mut sbindings,
                            &mut sscore,
                        ) {
                            sok = false;
                            break;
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
            // M29: 同一形参名在 pattern 中多次出现时, 绑定必须一致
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
                    // M30.1: 非类型实参匹配 (`conditional<false, T, F>` 的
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
        // M30.1: 按偏特化形参名对齐绑定值; pattern 中未出现的形参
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

    /// D212: 取头段 `name<args>` **已实例化**的类体。实例必须已在 `inst_cache` 里
    /// (引用点的 `collect_template_refs_*` 负责触发实例化)。
    fn instance_class_of(&self, name: &str, args: &[MangleType]) -> Option<ClassDecl> {
        // [temp.arg.nontype]: 实参表折叠后才能命中 `enable_if<true, T>` 这类实例
        let name = self.canonical_name(name);
        let args = self.fold_args(args);
        let inst = self.inst_cache.get(&Self::key_for(&name, &args))?;
        match inst {
            CppDecl::Class(c) => Some(c.clone()),
            _ => None,
        }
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
    pub fn resolve_type_chain(
        &self,
        name: &str,
        args: &[MangleType],
        tail: &[TplSegment],
    ) -> Option<MangleType> {
        if tail.is_empty() {
            return None;
        }
        let class = self.instance_class_of(name, args)?;
        self.resolve_links(&class, tail, 0)
    }

    /// D212: 在类体 `class` 的作用域里解释链接序列 `tail` (见
    /// [`Self::resolve_type_chain`] 的语义)。`hop` 只是防环预算: 别名目标指向另一个
    /// 类再往下钻时, 递归深度由源文本的链长决定, 但 `Class(n)` 回查实例可能自指。
    fn resolve_links(&self, class: &ClassDecl, tail: &[TplSegment], hop: u32) -> Option<MangleType> {
        const MAX_CHAIN_HOPS: u32 = 16;
        if tail.is_empty() || hop >= MAX_CHAIN_HOPS {
            return None;
        }
        let (link, rest) = tail.split_first()?;
        // 折叠链接自己的实参表: 与头段同一口径 ([temp.arg.nontype]), 否则
        // `init_cast<sizeof...(Cs) >= N>` 这类依赖实参永远对不上实例。
        let link_args = self.fold_args(&link.args);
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
    /// D169: `member_args` 非空时成员是**成员别名模板**
    /// (`__conditional<C>::template type<I, E>`): 在实例类体里找包装该 typedef 的
    /// 成员模板, 把成员模板形参 (书写序, 含未命名形参占位) 按位代入成员实参表。
    /// 这是「取一个类作用域里的类型别名」的**唯一**规则, `instance_typedef` 与链式
    /// 解析共用它, 不存在第二份实现。
    fn class_alias_target(
        &self,
        class: &ClassDecl,
        member: &str,
        member_args: &[MangleType],
    ) -> Option<MangleType> {
        if member_args.is_empty() {
            return class.members.iter().find_map(|m| match m {
                CppDecl::Typedef { name: tn, target } if tn == member => Some(target.clone()),
                // D232 [dcl.enum]/2: 类体里写 `enum E { … };` 同样把 `E` 引入成**类型名**
                // —— 它是成员类型名, 与 typedef 同一地位 (scoped enum 亦同)。过去这条
                // 查找只认 `Typedef`, 于是 GCC `machmode.h:36` 的
                // `template<typename T> struct mode_traits { enum from_int {…}; }`
                // 在 `[expr.type.conv]` 的函数式转换
                // `typename mode_traits<T>::from_int (m)` 上取不到类型, 调用点退化成
                // 「把类名当值用」的硬错 (实测 generator 18/26 TU 的首错)。
                // 键的书写沿用嵌套类同一约定 ([`Self::resolve_links`] 返回
                // `Class(嵌套类名)`): 嵌套 enum 也按**自己的名字**登记。
                CppDecl::Enum { name: en, .. } if en == member => {
                    Some(MangleType::Class(en.clone()))
                },
                _ => None,
            });
        }
        class.members.iter().find_map(|m| match m {
            CppDecl::Template {
                decl,
                params: targs,
                ..
            } => match &**decl {
                CppDecl::Typedef { name: tn, target } if tn == member => {
                    // 按位配对: 成员模板形参名 (含未命名空串) 与实参一一对应,
                    // 未命名形参不会与任何类型名匹配, 代入自然无副作用。
                    let names: Vec<String> = targs.params.iter().map(|p| p.name.clone()).collect();
                    Some(substitute_type(target, &names, member_args))
                },
                _ => None,
            },
            _ => None,
        })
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
    fn class_member_class(&self, class: &ClassDecl, name: &str, args: &[MangleType]) -> Option<ClassDecl> {
        if args.is_empty() {
            let flat = if is_instance_class_name(&class.name) {
                nested_instance_name(&class.name, name)
            } else {
                String::new()
            };
            return class.members.iter().find_map(|m| match m {
                CppDecl::Class(inner) if inner.name == name || inner.name == flat => {
                    Some(inner.clone())
                },
                _ => None,
            });
        }
        class.members.iter().find_map(|m| match m {
            CppDecl::Template {
                decl,
                params: targs,
                ..
            } => match &**decl {
                CppDecl::Class(inner) if inner.name == name => {
                    let names: Vec<String> = targs.params.iter().map(|p| p.name.clone()).collect();
                    let inst_name = {
                        let base = nested_instance_name(&class.name, name);
                        if args.is_empty() {
                            base
                        } else {
                            let key = args
                                .iter()
                                .map(|a| type_key(a).replace("::", "_"))
                                .collect::<Vec<_>>()
                                .join("_");
                            format!("{}_{}", base, key)
                        }
                    };
                    match substitute_decl(&CppDecl::Class(inner.clone()), &names, args, Some(&inst_name)) {
                        CppDecl::Class(c) => Some(c),
                        _ => None,
                    }
                },
                _ => None,
            },
            _ => None,
        })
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
                self.inst_cache.iter().find_map(|(_, d)| match d {
                    CppDecl::Class(c) if &c.name == n => Some(c.clone()),
                    _ => None,
                })
            },
            MangleType::Template { name, args } => self.instance_class_of(name, args),
            _ => None,
        }
    }

    /// G13: 查找全特化：精确匹配优先
    pub fn find_full_spec(&self, name: &str, args: &[MangleType]) -> Option<&FullSpecEntry> {
        let canon = self.canonical_name(name);
        let name = canon.as_str();
        // 快路: 逐字比对 (与 D2xx 之前完全一致, 不付归一的代价)。归一是**单调**的
        // (两侧同源的函数), 快路能命中的在兜底里同样命中, 故先跑便宜的一侧。
        if let Some(hit) = self.full_specs.iter().find(|full| {
            full.name == name
                && full.specific_args.len() == args.len()
                && full
                    .specific_args
                    .iter()
                    .zip(args.iter())
                    .all(|(s, a)| type_key(s) == type_key(a))
        }) {
            return Some(hit);
        }
        // D2xx 兜底: 两侧都过「折叠 + 省略默认实参补齐」再比一次。全特化同样可以
        // 省略带默认的实参 (`template<> struct X<false>` 是 `X<false, true>` 的简写),
        // 而使用点可能反过来写全 —— 只有把两侧都归一到主模板声明的完整元数,
        // 「同一个类只有一个实体」这条身份不变量才成立。
        let req = self.fill_default_args_for_matching(name, &self.fold_args(args));
        self.full_specs.iter().find(|full| {
            if full.name != name {
                return false;
            }
            let spec = self.fill_default_args_for_matching(name, &self.fold_args(&full.specific_args));
            spec.len() == req.len()
                && spec
                    .iter()
                    .zip(req.iter())
                    .all(|(s, a)| type_key(s) == type_key(a))
        })
    }

    /// G13: Find the best matching instantiation with priority:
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
        PatternArg::Spec { primary, args } => Some(MangleType::Template {
            name: primary.clone(),
            args: args
                .iter()
                .map(pattern_arg_to_type)
                .collect::<Option<Vec<_>>>()?,
        }),
    }
}

impl TemplateRegistry {
    /// G13: 将全特化体展开成一个具名类声明.
    ///
    /// 只重命名 (主模板名 -> 实例名), 基类 / 全部成员 / 访问级别原样搬运:
    /// 特化体就是一个完整的类, 不存在“从主模板继承布局”这回事.
    fn full_class_to_decl(&self, class: &ClassDecl, inst_name: &str) -> CppDecl {
        let mut out = class.clone();
        out.name = inst_name.to_string();
        CppDecl::Class(out)
    }
}

///判断 pattern 文本是否是形参名 (通配符)
fn is_param_name(pat: &str, param_names: &[String]) -> bool {
    param_names.iter().any(|p| p == pat)
}

impl TemplateRegistry {
    fn is_param_name_internal(pat: &str, param_names: &[String]) -> bool {
        is_param_name(pat, param_names)
    }

    /// M30.1: Parse non-type pattern key from string.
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
            if let CppDecl::Typedef { name, target } = m {
                for key in [
                    format!("{}::{}", qualified, name),
                    format!("{}::{}", c.name, name),
                ] {
                    self.member_typedefs.entry(key).or_insert_with(|| target.clone());
                }
            }
        }
        for m in &c.members {
            if let CppDecl::Class(inner) = m {
                self.index_plain_class_rec(&qualified, inner, true);
            }
        }
    }

    /// 记下一个**命名空间作用域类型名** (类 / typedef / using) 的书写裸名与它所在的
    /// 前缀。同前缀重复登记 = 头文件重 include, 幂等。见 [`Self::type_name_prefixes`]。
    fn note_type_name_prefix(&mut self, bare: &str, prefix: &str) {
        if bare.is_empty() || bare.contains("::") {
            return;
        }
        let e = self.type_name_prefixes.entry(bare.to_string()).or_default();
        if !e.iter().any(|p| p == prefix) {
            e.push(prefix.to_string());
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

    /// 登记一个 **typedef / using 别名**。
    ///
    /// 只登记**命名空间/全局作用域**的别名: 类体内的 `typedef T type;` 是**依赖名**
    /// (它的含义取决于实例化后的实参), 已由 `collect_member_names` 记在类体的成员名
    /// 表里; 把它当全局别名登记会让所有 `X::type` 共用一个目标类型, SFINAE 判据反而
    /// 失真。键名规则与 [`Self::index_plain_class`] 一致 (限定名 + 末段名, 末段先登记者赢)。
    pub fn index_type_alias(&mut self, prefix: &str, name: &str, target: &MangleType) {
        // D204: 别名与类名同为「命名空间作用域的类型名」, 进同一张裸名前缀表。
        self.note_type_name_prefix(name, prefix);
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
        if let Some(CppDecl::Class(c)) = self.inst_cache.get(&Self::key_for(name, &args)) {
            if let Some(v) = self.class_decl_const(c, member, depth + 1) {
                return Some(v);
            }
        }
        let (decl, params, bound) = self.matched_class_body(name, &args);
        if params.is_empty() {
            let v = match &decl {
                CppDecl::Class(c) => self.class_decl_const(c, member, depth + 1),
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
                let c = substitute_class_consts(&c, &params, &bound);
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
        })?;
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
                canon, member, full, if full.is_empty() { "" } else { "::" }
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
                || self.templates.iter().any(|t| t.name == n)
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
        match self.matched_class_body(name, &args) {
            // 名字不在注册表 (模板模板形参占位等): 不剪候选
            (CppDecl::Empty, _, _) => true,
            (CppDecl::Class(c), _, _) => self.class_decl_has_member(&c, member, depth),
            _ => true,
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
            BestMatchResult::PartialSpec(_) => match self.pick_partial(name, args) {
                // 偏特化体自带一套形参 (`enable_if<true, T>` 只有 `T`), 绑定由
                // `pick_partial` 给出; 两者长度一致才能代入
                Some((decl, names, bound)) if bound.len() == names.len() => (decl, names, bound),
                _ => (CppDecl::Empty, Vec::new(), Vec::new()),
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
    pub fn fold_args(&self, args: &[MangleType]) -> Vec<MangleType> {
        args.iter().map(|a| self.fold_arg(a, 0)).collect()
    }

    /// 折叠**单个**类型/实参形态 (`X<Args>::member` 是常量时得 `NonType`,
    /// 依赖子式叶子全成常量时也一样)。用于下游展开嵌套名时区分“值”与“类”。
    pub fn fold_constant(&self, ty: &MangleType) -> MangleType {
        self.fold_arg(ty, 0)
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
                let inner = self.fold_args_inner(args, depth);
                // D212: 链上每一段的实参表都要折 (口径 = 「整条链的实参」, 见
                // `MangleType::tpl_all_args`); 段名与段的次序原样保留。
                let folded_tail: Vec<TplSegment> = tail
                    .iter()
                    .map(|l| {
                        TplSegment::with_args(l.name.clone(), self.fold_args_inner(&l.args, depth))
                    })
                    .collect();
                let all_links_plain = folded_tail.iter().all(|l| l.args.is_empty());
                // D169: 带成员实参表的引用是**类型别名**而非常量, 不试折常量。
                // D212: 常量折解只对**单链接**的 `X<args>::m` 有意义 —— 多段链的
                // 末段挂在「类型 / 命名空间路径」上, 猜不得, 存在性与取值一律交回
                // [`Self::resolve_type_chain`] (钻不动 = 硬诊断, 不静默)。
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
                        if self.qualifier_is_not_a_type(name) {
                            let q = normalize_written_arg_text(name);
                            if !q.contains(' ') {
                                return MangleType::Class(format!("{q}::{member}"));
                            }
                        }
                    } else if let Some(c) =
                        self.member_const_written_name(name, &inner, member, depth)
                    {
                        return c;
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
                name: name.clone(),
                args: self.fill_template_id(name, &self.fold_args_inner(args, depth), depth),
            },
            // D87: 折叠保持类型身份 —— 所指 cv 跟着一起折。
            MangleType::Pointer { to_cv, to: t } => {
                MangleType::ptr_cv(*to_cv, Box::new(self.fold_arg(t, depth + 1)))
            },
            MangleType::Reference { to_cv, to: t } => {
                MangleType::lref_cv(*to_cv, Box::new(self.fold_arg(t, depth + 1)))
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
            // [temp.dep.constexpr]: 依赖子式的叶子先折 (逐级代入实例常量), 全部
            // 叶子都成了 `NonType` 才能求运算值; 否则保留结构 (下一次再试)。
            MangleType::NtExpr(op, operands) => {
                let inner = self.fold_args_inner(operands, depth);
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
                let bare_prefix_unique = matches!(
                    self.type_name_prefixes.get(n).map(|v| v.len()),
                    Some(1)
                );
                let may_fold = if n.contains("::") {
                    self.type_aliases.contains_key(n)
                } else {
                    bare_prefix_unique && self.type_aliases.contains_key(n)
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
                        None => ty.clone(),
                    },
                }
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
            init: Some(old),
            ..
        } = m
        {
            let sub = substitute_expr(old, params, args);
            *old = sub;
        }
    }
    out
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
                    Some(MangleType::Class(cn)) => {
                        if b.template_args.is_none() {
                            nb.name = cn.clone();
                        }
                    },
                    // 实参本身是类模板特化 (`: Base<T>` 实例化后是 `Base<int>`):
                    // 名字取模板名, 实参表由下面统一代入。
                    Some(MangleType::Template { name, args: ta }) => {
                        nb.name = name.clone();
                        nb.template_args
                            .get_or_insert_with(Vec::new)
                            .extend(ta.clone());
                    }
                    // 标量 / 非类型 / 引用实参不能当基类 ([class.derived]/2 要求完整
                    // 类类型): 保留原名, 让既有的「base class not found」如实报出。
                    _ => {}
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

/// 折叠一个类体的编译期常量与基类子句
fn plain_class_info(c: &crate::cpp::parser::ClassDecl) -> PlainClassInfo {
    let mut info = PlainClassInfo::default();
    for b in &c.bases {
        info.bases
            .push((b.name.clone(), b.template_args.clone().unwrap_or_default()));
    }
    collect_class_consts(&c.members, &mut info.consts);
    collect_member_names(&c.members, &mut info.member_names);
    info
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
fn collect_bindings(
    pt: &MangleType,
    at: &MangleType,
    names: &[String],
    out: &mut Vec<(String, MangleType)>,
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
    let derefed: Option<MangleType> = match at {
        MangleType::Reference { to, .. }
            if !matches!(pt, MangleType::Reference { .. }) => {
            Some((**to).clone())
        },
        _ => None,
    };
    let at = derefed.as_ref().unwrap_or(at);
    match (pt, at) {
        (MangleType::Class(n), _) if names.iter().any(|x| x == n) => {
            // 形参名直接对应实参 (整棵)
            out.push((n.clone(), at.clone()));
        },
        (MangleType::Pointer { to: a, .. }, MangleType::Pointer { to: b, .. }) => {
            collect_bindings(a, b, names, out)
        },
        (MangleType::Template { args: pa, .. }, MangleType::Template { args: aa, .. }) => {
            for (x, y) in pa.iter().zip(aa.iter()) {
                collect_bindings(x, y, names, out);
            }
        },
        // 引用形参: 按 [temp.deduct.call]/1 先剥掉参考再推 (`const T&` ← `int` 值实参)
        (MangleType::Reference { to: a, .. }, MangleType::Reference { to: b, .. }) => {
            collect_bindings(a, b, names, out)
        },
        (MangleType::Reference { to: a, .. }, _) => collect_bindings(a, at, names, out),
        _ => {},
    }
}

/// G12/M52: 从**包形参**的 N 个实参推导出包模板形参.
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
        MangleType::Pointer { to, .. } | MangleType::Reference { to, .. } => {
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
fn substitute_type_spelling(ty: &str, params: &[String], args: &[MangleType]) -> String {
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
        matches!(
            t,
            MangleType::Pointer { .. } | MangleType::Reference { .. }
        )
    }
    // 类族名: 值本身就是类/联合/枚举, 或**恰好一层**指向类族。更深一层与模板类型
    // (`Template`/`TplMember`) 一律返回 None ⇒ 不参与否决。
    fn record(t: &MangleType) -> Option<&str> {
        match t {
            MangleType::Class(n) => Some(n.as_str()),
            MangleType::Pointer { to, .. } | MangleType::Reference { to, .. } => {
                match &**to {
                    MangleType::Class(n) => Some(n.as_str()),
                    _ => None,
                }
            },
            _ => None,
        }
    }
    if type_key(param) == type_key(arg) {
        return true;
    }
    match (record(param), record(arg)) {
        (Some(p), Some(a)) => {
            // 值与指针/引用之间没有隐式转换 (0/NULL 那一类实参推出来是标量, 走不到这里)
            if by_ref(param) != by_ref(arg) {
                return false;
            }
            p == a
        },
        _ => true,
    }
}

pub fn substitute_type(ty: &MangleType, params: &[String], args: &[MangleType]) -> MangleType {
    substitute_type_ex(ty, params, args, false)
}

/// G12/M52: `in_pattern` = 当前正处在一个**展开模式** (`VariadicPack` 的 payload)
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
                    match args.get(idx) {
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
        // G12/M52: 包类型本身 recurse 到元素 (之前由下面的 `other => clone()`
        // 直接原样返回, 导致 `A...` 里的 `A` 永远替换不掉), 并进入模式语境.
        MangleType::VariadicPack(packed) => MangleType::VariadicPack(
            packed
                .iter()
                .map(|t| substitute_type_ex(t, params, args, true))
                .collect(),
        ),
        // D87: 替换保持类型身份 —— 所指 cv 跟着一起代入。
        MangleType::Pointer { to_cv, to: t } => MangleType::ptr_cv(*to_cv, Box::new(sub(t))),
        MangleType::Reference { to_cv, to: t } => MangleType::lref_cv(*to_cv, Box::new(sub(t))),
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
                ArrayBound::Deferred(b) => ArrayBound::Deferred(std::rc::Rc::new(DeferredArrayBound {
                    text: b.text.clone(),
                    expr: substitute_expr(&b.expr, params, args),
                })),
                other => other.clone(),
            };
            MangleType::ArrayDyn(Box::new(elem), bound)
        },
        MangleType::Template { name, args: tas } => MangleType::Template {
            name: name.clone(),
            args: tas.iter().map(sub).collect(),
        },
        // M30: `Tpl<Args>::member` 的实参递归替换; name/member 保留
        // (typedef 展开由 lower 在查 inst_typedefs 时完成)
        // D212: 链上**每一段**的实参表都代入, 段名保留 (与头段同一口径)。
        // 只折头段而漏掉中间段, 就等于把第 3 段以后的依赖形参洗成非依赖 ——
        // 静默错值。
        MangleType::TplMember { name, args, tail } => MangleType::TplMember {
            name: name.clone(),
            args: args.iter().map(sub).collect(),
            tail: tail
                .iter()
                .map(|l| {
                    TplSegment::with_args(l.name.clone(), l.args.iter().map(sub).collect())
                })
                .collect(),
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
        other => other.clone(),
    }
}

/// Re-parse substituted declaration text and perform semantic analysis for dependent names
/// This implements the G14 Route A approach: keep text substitution but add semantic pass on top
pub fn substitute_and_resolve(
    decl: &CppDecl,
    params: &[String],
    args: &[MangleType],
    class_rename: Option<&str>,
) -> Result<CppDecl, String> {
    // Step 1: Text substitution (existing behavior)
    let substituted = substitute_decl(decl, params, args, class_rename);

    // G14 TODO: Future enhancement - re-parse and run semantic analysis:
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
            member,
        } => CppExpr::TplStaticAccess {
            name: name.clone(),
            args: targs
                .iter()
                .map(|a| substitute_type(a, params, args))
                .collect(),
            member: member.clone(),
        },
        CppExpr::TemplateIdent { name, args: targs } => CppExpr::TemplateIdent {
            name: name.clone(),
            args: targs
                .iter()
                .map(|a| substitute_type(a, params, args))
                .collect(),
        },
        CppExpr::PtrMember(o, s) => {
            CppExpr::PtrMember(Box::new(substitute_expr(o, params, args)), s.clone())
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
        CppExpr::NewArr { ty, count } => CppExpr::NewArr {
            ty: substitute_type_spelling(ty, params, args),
            count: Box::new(substitute_expr(count, params, args)),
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
            if let [seg] = path.as_slice() {
                if let Some(MangleType::Template { name: tn, args: ta }) =
                    params.iter().position(|p| p == seg).and_then(|idx| args.get(idx))
                {
                    return CppExpr::TplStaticAccess {
                        name: tn.clone(),
                        args: ta.clone(),
                        member: name.clone(),
                    };
                }
            }
            let mut new_path = Vec::with_capacity(path.len());
            for seg in path {
                match params.iter().position(|p| p == seg).and_then(|idx| args.get(idx)) {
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
        // D260: 块作用域 typedef 的目标类型同样是**依赖**的 (`typedef std::pair<T *, U *>
        // pair_t;`), 实例化时必须代入实参 —— 别名一旦留成形参名, 下游没有任何一处能
        // 把它折回真类型 (使用点写的是别名名, 不是 `T`)。
        CppStmt::Typedef { names } => CppStmt::Typedef {
            names: names
                .iter()
                .map(|(n, ty)| (n.clone(), substitute_type(ty, params, args)))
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
                };
            }
            CppStmt::LocalVar {
                ty: substitute_type(ty, params, args),
                name: name.clone(),
                init: init.as_ref().map(|x| substitute_expr(x, params, args)),
                is_volatile: *is_volatile,
                is_const: *is_const,
            }
        },
        CppStmt::StaticLocal {
            ty,
            name,
            init,
            is_volatile,
            is_const,
        } => CppStmt::StaticLocal {
            ty: substitute_type(ty, params, args),
            name: name.clone(),
            init: init.as_ref().map(|x| substitute_expr(x, params, args)),
            is_volatile: *is_volatile,
            is_const: *is_const,
        },
        CppStmt::LocalVarList { spec, declarators } => {
            // 共享的 decl-specifier 替换一次; 每个 declarator 只替换自己的初始化式
            // (`*` / `&` / `[N]` 层级不携带模板名, 原样保留)。
            // M53: 某个 declarator 的**名字遮蔽**了同名模板形参时, 它的初始化式
            // 按 C++ 作用域规则已经指向新变量, 那条不再替换。
            CppStmt::LocalVarList {
                spec: DeclSpec {
                    ty: substitute_type(&spec.ty, params, args),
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
                        init: if params.iter().any(|p| p == &d.name) {
                            d.init.clone()
                        } else {
                            d.init.as_ref().map(|x| substitute_expr(x, params, args))
                        },
                        bit_width: d.bit_width.clone(),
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
        CppStmt::CoAwait(e) => CppStmt::CoAwait(substitute_expr(e, params, args)),
        CppStmt::CoYield(e) => CppStmt::CoYield(substitute_expr(e, params, args)),
        CppStmt::CoReturn(e) => {
            CppStmt::CoReturn(e.as_ref().map(|x| substitute_expr(x, params, args)))
        },
        CppStmt::Decl(d) => CppStmt::Decl(substitute_decl(d, params, args, None)),
        other => other.clone(),
    }
}

/// 递归替换语句体
pub fn substitute_body(b: &CppBody, params: &[String], args: &[MangleType]) -> CppBody {
    CppBody {
        stmts: b
            .stmts
            .iter()
            .map(|s| substitute_stmt(s, params, args))
            .collect(),
        is_decl: b.is_decl,
    }
}

/// M51: 类模板的**注入类名**候选集合.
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

/// 递归替换声明内的模板形参类型
/// class_rename: 类模板实例化时新的类名 (成员函数/ctor 的 class 字段同步改写)
pub fn substitute_decl(
    d: &CppDecl,
    params: &[String],
    args: &[MangleType],
    class_rename: Option<&str>,
) -> CppDecl {
    /// M53: 把被函数形参**遮蔽**的模板形参从替换表里摘掉 (params/args 下标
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
            // M51: 类模板实例化时把**注入类名** (injected-class-name) 也绑到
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
                    if let CppDecl::Class(inner) = m {
                        if used.iter().any(|x| x == &inner.name) {
                            continue;
                        }
                        used.push(inner.name.clone());
                        out.push((
                            inner.name.clone(),
                            nested_instance_name(&new_name, &inner.name),
                        ));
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
                        // 成员**模板**类 (`CppDecl::Template { decl: Class }`) 不在 `nested`
                        // 表里 (它不是直接的 `CppDecl::Class`), 因此沿用外层 `class_rename`
                        // = 修前语义, 实例体内以短名引用它会留 `unknown class type: K`。
                        // 这条是 D115 f2 矩阵 f9 实测登记的正交缺陷 (**D122**), 单站单根因,
                        // 不并入本站修法; 方向是干净拒绝, 不是静默错值。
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
            ..
        } => CppDecl::FreeFn {
            ret: substitute_type(ret, params, args),
            name: name.clone(),
            params: ps
                .iter()
                .map(|(n, t)| (n.clone(), substitute_type(t, params, args)))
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
        } => {
            let new_class = class_rename
                .map(|n| n.to_string())
                .unwrap_or_else(|| class.clone());
            CppDecl::MemberFn {
                class: new_class,
                ret: substitute_type(ret, params, args),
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
            }
        },
        CppDecl::Ctor {
            class,
            params: ps,
            inits,
            body,
            is_virtual,
            is_explicit,
            is_noexcept,
            is_inline: _,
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
                inits: {
                    let (bp, ba) = body_subst(params, args, ps);
                    inits
                        .iter()
                        .map(|i| crate::cpp::parser::CppCtorInit {
                            name: i.name.clone(),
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
            }
        },
        CppDecl::Dtor {
            class,
            body,
            is_virtual,
            is_noexcept,
            is_inline: _,
            is_defaulted,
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
            // 的初值就让 traits 的常量再也折不出来。初值本身也是**依赖表达式**,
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
        } => CppDecl::Template {
            params: tp.clone(),
            decl: Box::new(substitute_decl(inner, params, args, class_rename)),
            requires: requires.clone(),
            is_export: *is_export,
        },
        // M30: typedef 目标类型形参替换 (`typedef T type;` 在实例
        // 类中变为 `typedef <Arg> type;`, 供 TplMember 引用展开)
        CppDecl::Typedef { target, name } => CppDecl::Typedef {
            target: substitute_type(target, params, args),
            name: name.clone(),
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
            type_key(&ptr(CvBits { is_const: true, is_volatile: true }, MangleType::Int)),
            "p_cv_int"
        );
        assert_eq!(
            type_key(&ptr(CvBits::CONST, MangleType::Class("base_t".into()))),
            "p_c_base_t"
        );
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
            .note("wi", 1, 1, Vec::new());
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
                .note(ns, 1, 1, Vec::new());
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
            .note("", 1, 1, Vec::new());
        assert_eq!(glob.canonical_name("box"), "box");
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
        let ns = CppExpr::QualifiedAccess(
            vec!["std".to_string(), "move".to_string()],
            "x".to_string(),
        );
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
                    member: "hash".to_string(),
                }
            ),
            "template-id 实参必须保结构下发, 不许留下裸形参名"
        );
        // 反向半边: **多段**限定名里那一枚 template-id 无法在 `path` 中建模
        // (`TplStaticAccess` 只有一枚限定符), 逐段代入规则对它不适用 —— 原样保留,
        // 由 sema 那层发它既有的硬错。这一条钉住「不能表示就不猜」。
        let deep = CppExpr::QualifiedAccess(
            vec!["Traits".to_string(), "Inner".to_string()],
            "x".to_string(),
        );
        assert_eq!(
            format!("{:?}", substitute_expr(&deep, &params, &args)),
            format!(
                "{:?}",
                CppExpr::QualifiedAccess(
                    vec!["Traits".to_string(), "Inner".to_string()],
                    "x".to_string()
                )
            )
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
            },
        );
        reg.plain_classes.insert(
            "B".to_string(),
            PlainClassInfo {
                consts: vec![("SHARED".to_string(), 2)],
                bases: vec![],
                member_names: vec![],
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
            type_key(&MangleType::ArrayDyn(
                Box::new(MangleType::Int),
                ArrayBound::Dep("N".into())
            )),
            key_of("N")
        );
        // `Dep` 的 key **与本轮改动前逐字节相同** (既有实例名/偏特化 pattern 不受影响)。
        assert_eq!(
            type_key(&MangleType::ArrayDyn(
                Box::new(MangleType::Int),
                ArrayBound::Dep("N".into())
            )),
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
                    is_inline: false,
                    class: "Box".to_string(),
                    params: vec![("v".to_string(), MangleType::Class("T".to_string()))],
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
            body: CppBody {
                stmts: vec![CppStmt::Return(Some(CppExpr::Ident("a".to_string())))],
                is_decl: false,
            },
            is_noexcept: false,
            trailing_ret_type: None,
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
            body: CppBody {
                stmts: vec![CppStmt::Return(Some(CppExpr::IntLit(42)))],
                is_decl: false,
            },
            is_noexcept: false,
            trailing_ret_type: None,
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
            body: CppBody {
                stmts: vec![CppStmt::Return(Some(CppExpr::Ident("x".to_string())))],
                is_decl: false,
            },
            is_noexcept: false,
            trailing_ret_type: None,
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
        assert_eq!(
            reg.fold_args(&elided),
            written,
            "省略的默认实参必须在折叠时就补齐到完整元数"
        );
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
        let call_arg_tys = [MangleType::ptr(Box::new(MangleType::Class("A".to_string())))];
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
        assert_eq!(
            d208_keys(&norm),
            vec!["int".to_string(), "wi_VAR".to_string()],
            "默认实参必须折成 `wi::VAR` 的书写身份 (实测折前是 tm_int_traits_int_precision_type)"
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
        // 选中偏特化 (rank=7) 而不是主模板 (rank=1) —— 静默取主模板就是本墙的病灶
        for args in [norm.as_slice(), written.as_slice()] {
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
            vec!["int".to_string(), "wi_VAR".to_string()],
            "只有前置声明也必须补齐到完整元数 (修前这里是单段 [int])"
        );
        let inst = reg
            .instantiate_class("pct", &norm)
            .expect("偏特化体必须实例化出来 (修前是 None -> undeclared tpl static access)");
        let CppDecl::Class(c) = &inst else {
            panic!("not a class");
        };
        assert!(
            c.members.iter().any(|m| matches!(m, CppDecl::MemberVar { name, .. } if name == "rank")),
            "偏特化体 (rank) 必须被选中, 实得 {:?}",
            c.members
        );
        // 根因 5: 实例类名查询路径与补齐同源 (少一段就查不到已登记的实例)
        let elided = reg.instance_class_name("pct", &[MangleType::Int]);
        let full = reg.instance_class_name("pct", &norm.clone());
        assert!(elided.is_some(), "`pct<int>` 的实例名必须查得到 (少一段就是 undeclared tpl static access)");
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
            Some(&[PatternArg::Formal("T".to_string()), PatternArg::Concrete("wi_VAR".to_string())][..]),
            "带 token 空白的模式段 (`wi :: VAR`) 必须归一成结构化模式, 实得 {:?}",
            p.patterns
        );
    }

    /// 守零静默错值: 默认式折不出常量身份时**不许**凑出一个值、也不许让模式被
    /// 放宽成通配。少一段 -> 段数不符 -> 不匹配, 交回上游既有硬错路径。
    #[test]
    fn d208_unfoldable_default_never_fabricates_a_value() {
        let src = "\
template<typename T, int = Unknown::thing> struct zed { static const int rank = 1; };
template<typename T> struct zed<T, 3> { static const int rank = 7; };
";
        let mut reg = d208_reg(src);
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
        let mut reg = d208_reg(src);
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
}

// ===== G14: Route A - Dependent Name Resolution Tests =====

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
            is_inline: false,
            class: class.to_string(),
            ret: MangleType::Int,
            name: name.to_string(),
            params: vec![],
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
            is_inline: false,
            class: class.to_string(),
            params: vec![],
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
                },
                d115_memberfn("he", "probe"),
                d115_ctor("he"),
                CppDecl::Dtor {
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
        let he = d115_first_nested(&c);
        assert_eq!(he.name, "he");
        assert_eq!(d115_var_ty(&c, "h"), MangleType::Class("he".to_string()));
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
        let he = d115_first_nested(&c);
        assert_eq!(he.name, "he", "被占用的短名不该只把嵌套类改掉");
        assert_eq!(d115_ctor_class(he), "he", "被占用时成员归属该整条留着源短名");
        assert_eq!(he.member_access[0].0, "he", "被占用时访问表键不该单方面改名");
        assert_eq!(
            d115_var_ty(&c, "h"),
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
        assert_eq!(d115_var_ty(&c, "a"), MangleType::Class("__dcc_template_mp_int_he".to_string()));
        assert_eq!(d115_var_ty(&c, "b"), MangleType::Class("__dcc_template_mp_int_ho".to_string()));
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
                            MangleType::TplMember { name: _name, tail, .. } => {
                                // Name stays as template param name (_Iterator), but type args would be substituted
                                // For this test, we just verify it's still a TplMember after instantiation
                                assert_eq!(tail.last().map(|s| s.name.as_str()), Some("difference_type"));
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

// ===== G11: 模板模板参数实例化逻辑 =====

/// G11: 替换类型中的模板模板参数引用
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
            MangleType::Template {
                name: name.clone(),
                args: new_args,
            }
        },

        MangleType::TplMember { name, args, tail } => {
            let new_args: Vec<MangleType> = args
                .iter()
                .map(|a| substitute_template_refs_in_type(a, bindings))
                .collect();
            // D212: 链上每个链接的实参表都要代入, 漏一段就是「第 3 段以后
            // 的依赖名永远替换不掉」。
            let new_tail: Vec<TplSegment> = tail
                .iter()
                .map(|l| TplSegment::with_args(
                    l.name.clone(),
                    l.args
                        .iter()
                        .map(|a| substitute_template_refs_in_type(a, bindings))
                        .collect(),
                ))
                .collect();
            MangleType::tpl_chain(name.clone(), new_args, new_tail)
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

/// G11: 替换声明中的模板模板参数引用（简化版本）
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

/// G11: 增强版的 instantiate_decl，支持模板模板参数替换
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

// ===== END OF G11 CODE =====

// ===== M51: concept / requires / SFINAE 候选集语义回归测试 =====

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
            body: CppBody {
                stmts: vec![CppStmt::Return(Some(CppExpr::IntLit(0)))],
                is_decl: false,
            },
            is_noexcept: false,
            trailing_ret_type: None,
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

// ===== Stage 8.1/8.4/8.5/8.6/8.7: 模板迁入 sema 辅助函数 =====

/// Stage 8.5: 缓存键 `class:<name><arg0,arg1,...>` 编码。
///
/// 与 `instantiated_class_name` 的命名规则保持一致, 只是在前面加 `class:` 前缀
/// 区分函数实例化缓存 (`fn:<name>` 前缀, 见 `type_key_for_template_fn`)。
pub fn type_key_for_template(name: &str, args: &[MangleType]) -> String {
    format!("class:{}", instantiated_class_name(name, args))
}

/// Stage 8.5: 缓存键 `fn:<name>(arg0,arg1,...)` 编码。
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

/// Stage 8.4: 函数模板实例的 linkage 名 (`__dcc_template_fn_<name>_<arg-key>`)。
pub fn instantiated_fn_name(name: &str, args: &[MangleType]) -> String {
    let mut s = format!("__dcc_template_fn_{}", name);
    for a in args {
        s.push('_');
        s.push_str(&type_key(a));
    }
    s
}

/// Stage 8.6: 偏特化 pattern 特异性评分。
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

/// Stage 8.3: 把 `CxxType` 序列降级为 `MangleType` 序列 (用于函数模板实参推导)。
///
/// 失败的元素用 `MangleType::Class("<unknown>")` 占位, 保持 arity 一致, 让
/// 上游 `deduce_args` 仍能跑 ([temp.deduct]/8 的"全部静默移出"语义)。
///
/// 只覆盖 `CxxType` 的部分真实 variant: 内置类型 / Pointer / Reference / Array /
/// Class; Function / MemberPointer / Dependent / Alias / Enum 走 `__unknown__`。
pub fn cxx_type_to_mangle(ty: &crate::cpp::sema::CxxType) -> MangleType {
    use crate::cpp::sema::CxxType;
    match ty {
        CxxType::Void => MangleType::Void,
        CxxType::Bool => MangleType::Bool,
        CxxType::Integer {
            bits: 16,
            signed: false,
        } => MangleType::Ushort,
        CxxType::Integer {
            bits: 32,
            signed: false,
        } => MangleType::Uint,
        CxxType::Integer {
            bits: 64,
            signed: false,
        } => MangleType::Ulong,
        CxxType::Integer {
            bits: 8,
            signed: true,
        } => MangleType::Schar,
        CxxType::Integer {
            bits: 16,
            signed: true,
        } => MangleType::Short,
        CxxType::Integer {
            bits: 32,
            signed: true,
        } => MangleType::Int,
        CxxType::Integer {
            bits: 64,
            signed: true,
        } => MangleType::Long,
        CxxType::Integer { .. } => MangleType::Int,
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
        CxxType::Array(t, n) => MangleType::Array(Box::new(cxx_type_to_mangle(t)), n.unwrap_or(0)),
        CxxType::Class(cid) => MangleType::Class(format!("cls_{}", cid.0)),
        // `...` 有自己的 Itanium 码 (`z`); 落到兼底分支会被当成一个名字为
        // `__unknown__` 的**类类型**, 变参函数的链接名因此错编。
        CxxType::Ellipsis => MangleType::Ellipsis,
        _ => MangleType::Class("__unknown__".to_string()),
    }
}

/// Stage 8.7: 将 `MangleType` 序列化为可读文本 (供 requires/concept 体引用)。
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
        MangleType::Float => "float".into(),
        MangleType::Double => "double".into(),
        MangleType::LongDouble => "long double".into(),
        MangleType::Pointer { to: t, .. } => format!("{}*", mangle_type_to_text(t)),
        MangleType::Reference { to: t, .. } => format!("{}&", mangle_type_to_text(t)),
        MangleType::Array(t, _) => format!("{}[]", mangle_type_to_text(t)),
        MangleType::ArrayDyn(t, _) => format!("{}[]", mangle_type_to_text(t)),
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
                s.push_str(">::");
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
