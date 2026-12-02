//! C++ token 流 (最小扩展).
//!
//! dcc 的 C 词法 (src/tokens.rs) 足以识别 C++ 绝大部分标点 / 标识符
//! / 数字 / 字符串 / 字符字面量. 真正的 C++ 扩展点仅在关键字:
//!   class, public, private, protected, this, new, delete,
//!   operator, virtual, inline, explicit, namespace, using,
//!   template, typename, try, catch, throw, ...
//!
//! 本模块定义 CppToken, 与 C 词法保持兼容:
//!   - C 关键字 (int, return, if, while, ...) 仍走 C 的 TokKind
//!   - C++ 关键字映射到新的 CppKw 包装, parser 优先匹配
//!   - :: 双冒号被 lex 为单个 ColonColon 标点

use crate::diagnostics::Span;
use crate::tokens::{Tok, TokKind};
use std::sync::Arc;

/// C 关键字 → TokKind (共享, 避免 C++ lexer 漏识别 return 等关键字)
fn c_keyword_kind(s: &str) -> Option<TokKind> {
    Some(match s {
        "int" => TokKind::KwInt,
        "char" => TokKind::KwChar,
        "short" => TokKind::KwShort,
        "long" => TokKind::KwLong,
        "void" => TokKind::KwVoid,
        "float" => TokKind::KwFloat,
        "double" => TokKind::KwDouble,
        "signed" | "__signed__" => TokKind::KwSigned,
        "unsigned" => TokKind::KwUnsigned,
        "struct" => TokKind::KwStruct,
        "union" => TokKind::KwUnion,
        "enum" => TokKind::KwEnum,
        "typedef" => TokKind::KwTypedef,
        "if" => TokKind::KwIf,
        "else" => TokKind::KwElse,
        "while" => TokKind::KwWhile,
        "for" => TokKind::KwFor,
        "do" => TokKind::KwDo,
        "switch" => TokKind::KwSwitch,
        "case" => TokKind::KwCase,
        "default" => TokKind::KwDefault,
        "break" => TokKind::KwBreak,
        "continue" => TokKind::KwContinue,
        "return" => TokKind::KwReturn,
        "goto" => TokKind::KwGoto,
        "static" => TokKind::KwStatic,
        "extern" => TokKind::KwExtern,
        "const" | "__const__" | "__const" => TokKind::KwConst,
        "volatile" | "__volatile__" | "__volatile" => TokKind::KwVolatile,
        "inline" | "__inline__" | "__inline" => TokKind::KwInline,
        "restrict" | "__restrict__" | "__restrict" => TokKind::KwRestrict,
        "auto" => TokKind::KwAuto,
        "register" => TokKind::KwRegister,
        "sizeof" => TokKind::KwSizeof,
        "_Alignof" | "alignof" | "__alignof" | "__alignof__" => TokKind::KwAlignof,
        "_Atomic" => TokKind::KwAtomic,
        "_Bool" => TokKind::KwBool,
        // D172: C++ 保留字 `bool` 此前不在本表中 (只映射 C 的 `_Bool`), 于是被
        // 吐成 Ident("bool") —— 下游全部 KwBool 消费位 (声明分流 / 类型词 /
        // D60 functional-cast 门控等 11 处) 对其空等: libstdc++ `<type_traits>`
        // 的 `S<!bool(_Bn::value)>` (随 libcpp `errors.ii` 展开进真实语料)
        // 实参位解析失败 → 整条模板降级 Opaque。`bool` 是 C++ 基本类型
        // 关键字, 与 `_Bool` 归一同一 TokKind (本 lexer 仅 cpp 管线经过,
        // C 管线不经过, 对 C 语义零影响)。
        "bool" => TokKind::KwBool,
        "__int128" | "__int128_t" => TokKind::KwInt128,
        "__uint128_t" => TokKind::KwUInt128,
        "char16_t" => TokKind::KwChar16,
        "char32_t" => TokKind::KwChar32,
        _ => return None,
    })
}

/// C++ 关键字枚举 (仅 C 关键字之外的 C++ 扩展)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CppKw {
    Class,
    Public,
    Private,
    Protected,
    This,
    New,
    Delete,
    Operator,
    Virtual,
    Inline,
    Explicit,
    Namespace,
    Using,
    True,
    False,
    Nullptr,
    Static,
    Const,
    Friend,
    // 新增
    Template,
    Typename,
    Override,
    Final,
    Try,
    Catch,
    Throw,
    Constexpr,
    Consteval,
    Decltype,
    Typeid,
    DynamicCast,
    StaticCast,
    ReinterpretCast,
    ConstCast,
    Mutable,
    Volatile,
    Noexcept,
    ExplicitSpec,
    // 新增 (C++20)
    Concept,
    Requires,
    CoAwait,
    CoYield,
    CoReturn,
    Module,
    Import,
    Export,
    // C++20 杂项
    Char8T,
    ConstevalAuto,
    Constinit, // C++20: constinit 说明符
    /// D256 [dcl.attr.alignment]: `alignas (...)` 对齐说明符 (C++11 起是关键字)
    Alignas,
    // G3: User-defined literal operator
    UserDefinedLiteral,
}

impl CppKw {
    pub fn from_ident(s: &str) -> Option<Self> {
        Some(match s {
            "class" => Self::Class,
            "public" => Self::Public,
            "private" => Self::Private,
            "protected" => Self::Protected,
            "this" => Self::This,
            "new" => Self::New,
            "delete" => Self::Delete,
            "operator" => Self::Operator,
            "virtual" => Self::Virtual,
            "inline" => Self::Inline,
            "explicit" => Self::Explicit,
            "namespace" => Self::Namespace,
            "using" => Self::Using,
            "true" => Self::True,
            "false" => Self::False,
            "nullptr" => Self::Nullptr,
            "static" => Self::Static,
            "const" => Self::Const,
            "friend" => Self::Friend,
            "template" => Self::Template,
            "typename" => Self::Typename,
            "override" => Self::Override,
            "final" => Self::Final,
            "try" => Self::Try,
            "catch" => Self::Catch,
            "throw" => Self::Throw,
            "constexpr" => Self::Constexpr,
            "consteval" => Self::Consteval,
            // [keyword.alt]: GNU 给每个关键字两套下划线拼法 (`__decltype` /
            // `__decltype__`)。C 侧 [c_keyword_kind] 早已把 `__const`/`__inline`/
            // `__signed__` 等归一到规范 TokKind; C++ 侧此前 `decltype` 漏了这套,
            // 于是 libstdc++ `c++config.h` 的 `typedef __decltype(0.0bf16)
            // __bfloat16_t;`(随 libcpp `errors.ii` 展开进真实语料)里的 `__decltype`
            // 落进 Ident, parser 的 `at(CppKw::Decltype)` 判型全失 → 整条 typedef
            // 降级 Opaque。与 C 侧同构地把两套下划线拼法并归 Decltype。
            "decltype" | "__decltype" | "__decltype__" => Self::Decltype,
            "typeid" => Self::Typeid,
            "dynamic_cast" => Self::DynamicCast,
            "static_cast" => Self::StaticCast,
            "reinterpret_cast" => Self::ReinterpretCast,
            "const_cast" => Self::ConstCast,
            "mutable" => Self::Mutable,
            "volatile" => Self::Volatile,
            "noexcept" => Self::Noexcept,
            "concept" => Self::Concept,
            "requires" => Self::Requires,
            "co_await" => Self::CoAwait,
            "co_yield" => Self::CoYield,
            "co_return" => Self::CoReturn,
            "module" => Self::Module,
            "import" => Self::Import,
            "export" => Self::Export,
            "char8_t" => Self::Char8T,
            "constinit" => Self::Constinit,
            "alignas" => Self::Alignas,
            "operator\"\"" => Self::UserDefinedLiteral,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Class => "class",
            Self::Public => "public",
            Self::Private => "private",
            Self::Protected => "protected",
            Self::This => "this",
            Self::New => "new",
            Self::Delete => "delete",
            Self::Operator => "operator",
            Self::Virtual => "virtual",
            Self::Inline => "inline",
            Self::Explicit => "explicit",
            Self::Namespace => "namespace",
            Self::Using => "using",
            Self::True => "true",
            Self::False => "false",
            Self::Nullptr => "nullptr",
            Self::Static => "static",
            Self::Const => "const",
            Self::Friend => "friend",
            Self::Template => "template",
            Self::Typename => "typename",
            Self::Override => "override",
            Self::Final => "final",
            Self::Try => "try",
            Self::Catch => "catch",
            Self::Throw => "throw",
            Self::Constexpr => "constexpr",
            Self::Consteval => "consteval",
            Self::Decltype => "decltype",
            Self::Typeid => "typeid",
            Self::DynamicCast => "dynamic_cast",
            Self::StaticCast => "static_cast",
            Self::ReinterpretCast => "reinterpret_cast",
            Self::ConstCast => "const_cast",
            Self::Mutable => "mutable",
            Self::Volatile => "volatile",
            Self::Noexcept => "noexcept",
            Self::ExplicitSpec => "explicit",
            Self::Concept => "concept",
            Self::Requires => "requires",
            Self::CoAwait => "co_await",
            Self::CoYield => "co_yield",
            Self::CoReturn => "co_return",
            Self::Module => "module",
            Self::Import => "import",
            Self::Export => "export",
            Self::Char8T => "char8_t",
            Self::ConstevalAuto => "consteval",
            Self::Constinit => "constinit",
            Self::Alignas => "alignas",
            Self::UserDefinedLiteral => "operator\"\"",
        }
    }
}

/// C++ token (覆盖 C 词法的子集 + 扩展标点)
#[derive(Debug, Clone)]
pub enum CppTok {
    /// 透传 C token (标点 / 数字 / 字符串 / C 关键字)
    C(Tok),
    /// C++ 关键字
    Kw(CppKw, Span),
    /// `::` 作用域解析
    ColonColon(Span),
}

impl CppTok {
    pub fn span(&self) -> Span {
        match self {
            Self::C(t) => t.span.clone(),
            Self::Kw(_, s) | Self::ColonColon(s) => s.clone(),
        }
    }

    pub fn is_access_spec(&self) -> bool {
        matches!(self, Self::Kw(CppKw::Public | CppKw::Private | CppKw::Protected, _))
    }
}

/// C++ token 流
#[derive(Clone)]
pub struct CppLexer<'a> {
    pub src: &'a [u8],
    pub file: crate::diagnostics::FileId,
    pub pos: usize,
    pub line: u32,
    pub col: u32,
}

impl<'a> CppLexer<'a> {
    pub fn new(src: &'a [u8], file: &str) -> Self {
        Self {
            src,
            file: crate::diagnostics::intern_file(file),
            pos: 0,
            line: 1,
            col: 1,
        }
    }

    /// 构造已扫描 token 的 span。
    ///
    /// 约定: 各 `next_tok` 分支先把 `pos`/`col` 前进 token 长度, 再调用
    /// 本函数, 因此 token 起始列 = `self.col - len`。之前直接取 `self.col`
    /// 导致所有 C++ 诊断的列号整体右移一个 token 长度 (例如 `case` 关键字
    /// span 指向它后面的空白), 与 C 端诊断位置不一致。
    fn mk_span(&self, len: u32) -> Span {
        Span {
            file_id: self.file,
            line: self.line,
            col: self.col.saturating_sub(len),
            len,
        }
    }

    /// 跳过空白 / 注释 (C 风格 // 与 /* */)
    fn skip_trivia(&mut self) {
        // 一次性吃掉文件起始的 UTF-8 BOM (EF BB BF), C++ 标准视为
        // 行首无字符, 等价于无 BOM.
        if self.pos == 0
            && self.src.len() >= 3
            && self.src[0] == 0xEF
            && self.src[1] == 0xBB
            && self.src[2] == 0xBF
        {
            self.pos = 3;
        }
        loop {
            while self.pos < self.src.len() {
                let b = self.src[self.pos];
                if b == b'\n' {
                    self.line += 1;
                    self.col = 1;
                    self.pos += 1;
                } else if b == b' ' || b == b'\t' || b == b'\r' {
                    self.pos += 1;
                    self.col += 1;
                } else {
                    break;
                }
            }
            if self.pos + 1 < self.src.len() && &self.src[self.pos..self.pos + 2] == b"//" {
                while self.pos < self.src.len() && self.src[self.pos] != b'\n' {
                    self.pos += 1;
                    self.col += 1;
                }
                continue;
            }
            if self.pos + 1 < self.src.len() && &self.src[self.pos..self.pos + 2] == b"/*" {
                self.pos += 2;
                self.col += 2;
                while self.pos + 1 < self.src.len() && &self.src[self.pos..self.pos + 2] != b"*/" {
                    if self.src[self.pos] == b'\n' {
                        self.line += 1;
                        self.col = 1;
                    } else {
                        self.col += 1;
                    }
                    self.pos += 1;
                }
                if self.pos + 1 < self.src.len() {
                    self.pos += 2;
                    self.col += 2;
                }
                continue;
            }
            break;
        }
    }

    /// G1: Lex raw string literal R"delim(...)delim"
    ///
    /// `is_u8` 只有 `u8R"…"` 为真：拼接口径里 `u8` 是独立前缀，不能与裸字面量
    /// 混成同一枚 token kind。
    fn lex_raw_string(
        &mut self,
        prefix: crate::cpp::const_text::StrEncoding,
        is_u8: bool,
    ) -> Option<CppTok> {
        let save = (self.pos, self.col, self.line);
        let out = self.lex_raw_string_inner(prefix, is_u8);
        if out.is_none() {
            // 认不出 raw 形时**整体退回原词法位置**, 让 `R` 按普通标识符重扫。
            // 半途消费会把 `R"delim…` 的后半当成新 token 的开头, 症状是随机错位解析。
            self.pos = save.0;
            self.col = save.1;
            self.line = save.2;
        }
        out
    }

    fn lex_raw_string_inner(
        &mut self,
        prefix: crate::cpp::const_text::StrEncoding,
        is_u8: bool,
    ) -> Option<CppTok> {
        // Check if we have '"' after R
        if self.pos + 1 >= self.src.len() || self.src[self.pos + 1] != b'"' {
            return None; // Not a raw string
        }

        // Skip 'R' and first '"'
        self.pos += 2;
        self.col += 2;

        // [lex.raw]/1: `R" d-char-seq_opt ( r-char-seq_opt ) d-char-seq_opt "`。
        // d-char-seq 是**开引号与 `(` 之间**那一串 (可以为空), 不是「引号包着的
        // 名字」—— 早前这里把 `R"delim"` 当带定界符的形状, 于是真写法
        // `R"del(a")d"del)"` 被当无定界符、内容在第一个 `)"` 处提前结束,
        // 剩下的源码全落进字符串外 (实测整条语句降级 OpaqueStmt)。
        let delim_start = self.pos;
        while self.pos < self.src.len() && self.src[self.pos] != b'(' {
            let c = self.src[self.pos];
            // d-char-seq 只许是「源字符集中除空白、`(`、`)`、`\` 之外」的字符,
            // 且至多 16 字节 ([lex.raw]/2 的 implementation-limit 同 GCC)。
            if c == b'"' || c.is_ascii_whitespace() || c == b')' || c == b'\\' || c > 127 {
                return None;
            }
            if self.pos - delim_start >= 16 {
                return None;
            }
            self.pos += 1;
            self.col += 1;
        }
        let delimiter = if self.pos > delim_start {
            Some(
                std::str::from_utf8(&self.src[delim_start..self.pos])
                    .unwrap_or("")
                    .to_string(),
            )
        } else {
            None
        };

        // 定界符读完必须紧跟 `(`, 它才是 r-char-seq 的起点。
        if self.pos >= self.src.len() || self.src[self.pos] != b'(' {
            return None;
        }
        self.pos += 1;
        self.col += 1;

        // 找收尾序列 `)` + 定界符 + `"`。**每轮都必须前进** —— 早前定界符
        // 不匹配时用 `continue` 跳过了 `self.pos += 1`, `R"del(a")d")del"`
        // 这类内部出现 `)"` 的原文直接原地自旋 (实测 99.8% CPU)。
        let content_start = self.pos;
        let close = delimiter.as_deref().unwrap_or("");
        let mut k = content_start;
        while k < self.src.len() {
            // 只有 `)` + close + `"` 三者齐全才算收尾; 用切片比较一次性判定,
            // 免得逐字节匹配一半失败后再回退。
            let after = k + 1 + close.len();
            if self.src[k] == b')'
                && self.src[k + 1..].starts_with(close.as_bytes())
                && after < self.src.len()
                && self.src[after] == b'"'
            {
                let full_len = (after + 1 - content_start) as u32;
                let span = Span {
                    file_id: self.file,
                    line: self.line,
                    col: self.col.saturating_sub(full_len),
                    len: full_len,
                };
                // D65/D66 [lex.raw]: 原文在**词法层**就规范化成转义形态的正文
                // (每枚 `\` 写成 `\\`), 于是下游只见「字符串字面量」这一种表示。
                // 为什么不保留一个 raw 专用 token: 实测它需要改动语句判据、声明符
                // 判据、属性、宏串化、`sizeof` 一长串形状认得它, 漏一处就整条语句
                // 降级 OpaqueStmt (静默丢代码)。规范化后的正文与原文逐字节相同
                // (`\\` 在四套解码器里都还原成一枚 `\`), 所以这不是近似而是同构。
                let body = std::str::from_utf8(&self.src[content_start..k])
                    .unwrap_or("")
                    .replace('\\', "\\\\");

                self.pos = after + 1;
                self.col += full_len + 1;
                let kind = match prefix {
                    crate::cpp::const_text::StrEncoding::Narrow if is_u8 => TokKind::U8StringLit,
                    crate::cpp::const_text::StrEncoding::Narrow => TokKind::StringLit,
                    crate::cpp::const_text::StrEncoding::Wide => TokKind::WideStringLit,
                    crate::cpp::const_text::StrEncoding::Char16 => TokKind::Char16StringLit,
                    crate::cpp::const_text::StrEncoding::Char32 => TokKind::Char32StringLit,
                };
                return Some(CppTok::C(Tok {
                    kind,
                    span,
                    text: format!("\"{}\"", body).into(),
                }));
            }
            if self.src[k] == b'\n' {
                self.line += 1;
                self.col = 1;
            } else {
                self.col += 1;
            }
            k += 1;
        }
        // Unterminated raw string: 外层 rollback wrapper 会退回原位置按标识符重扫。
        None
    }

    /// 读一个 C++ token
    pub fn next_tok(&mut self) -> Option<CppTok> {
        self.skip_trivia();
        if self.pos >= self.src.len() {
            return None;
        }
        let b = self.src[self.pos];
        // G1: Raw string literal check (only if followed by ")。D65/D66: 同另一处,
        // 只认大写 `R` —— `r"x"` 不是 C++ 的字面量。
        if b == b'R' && self.pos + 1 < self.src.len() && self.src[self.pos + 1] == b'"' {
            return self.lex_raw_string(crate::cpp::const_text::StrEncoding::Narrow, false);
        }
        if b == b':' && self.pos + 1 < self.src.len() && self.src[self.pos + 1] == b':' {
            self.pos += 2;
            self.col += 2;
            return Some(CppTok::ColonColon(self.mk_span(2)));
        }
        // C++ 复合操作符: ->, ->*, --, -=, <<=, >>=
        if b == b'-' && self.pos + 1 < self.src.len() {
            let n = self.src[self.pos + 1];
            if n == b'>' {
                self.pos += 2;
                self.col += 2;
                // ->* (成员指针访问) 也归并到 Arrow, 后续解析按上下文区分
                return Some(CppTok::C(Tok {
                    kind: TokKind::Arrow,
                    span: self.mk_span(2),
                    text: "->".to_string().into(),
                }));
            }
            if n == b'-' {
                self.pos += 2;
                self.col += 2;
                return Some(CppTok::C(Tok {
                    kind: TokKind::MinusMinus,
                    span: self.mk_span(2),
                    text: "--".to_string().into(),
                }));
            }
            if n == b'=' {
                self.pos += 2;
                self.col += 2;
                return Some(CppTok::C(Tok {
                    kind: TokKind::MinusEq,
                    span: self.mk_span(2),
                    text: "-=".to_string().into(),
                }));
            }
        }
        if b == b'+' && self.pos + 1 < self.src.len() {
            let n = self.src[self.pos + 1];
            if n == b'+' {
                self.pos += 2;
                self.col += 2;
                return Some(CppTok::C(Tok {
                    kind: TokKind::PlusPlus,
                    span: self.mk_span(2),
                    text: "++".to_string().into(),
                }));
            }
            if n == b'=' {
                self.pos += 2;
                self.col += 2;
                return Some(CppTok::C(Tok {
                    kind: TokKind::PlusEq,
                    span: self.mk_span(2),
                    text: "+=".to_string().into(),
                }));
            }
        }
        if b == b'<' && self.pos + 1 < self.src.len() && self.src[self.pos + 1] == b'<' {
            self.pos += 2;
            self.col += 2;
            if self.pos < self.src.len() && self.src[self.pos] == b'=' {
                self.pos += 1;
                self.col += 1;
                return Some(CppTok::C(Tok {
                    kind: TokKind::ShlEq,
                    span: self.mk_span(3),
                    text: "<<=".to_string().into(),
                }));
            }
            return Some(CppTok::C(Tok {
                kind: TokKind::Shl,
                span: self.mk_span(2),
                text: "<<".to_string().into(),
            }));
        }
        if b == b'>' && self.pos + 1 < self.src.len() && self.src[self.pos + 1] == b'>' {
            self.pos += 2;
            self.col += 2;
            if self.pos < self.src.len() && self.src[self.pos] == b'=' {
                self.pos += 1;
                self.col += 1;
                return Some(CppTok::C(Tok {
                    kind: TokKind::ShrEq,
                    span: self.mk_span(3),
                    text: ">>=".to_string().into(),
                }));
            }
            return Some(CppTok::C(Tok {
                kind: TokKind::Shr,
                span: self.mk_span(2),
                text: ">>".to_string().into(),
            }));
        }
        if b == b'=' && self.pos + 1 < self.src.len() && self.src[self.pos + 1] == b'=' {
            self.pos += 2;
            self.col += 2;
            return Some(CppTok::C(Tok {
                kind: TokKind::EqEq,
                span: self.mk_span(2),
                text: "==".to_string().into(),
            }));
        }
        if b == b'!' && self.pos + 1 < self.src.len() && self.src[self.pos + 1] == b'=' {
            self.pos += 2;
            self.col += 2;
            return Some(CppTok::C(Tok {
                kind: TokKind::Ne,
                span: self.mk_span(2),
                text: "!=".to_string().into(),
            }));
        }
        if b == b'<' && self.pos + 1 < self.src.len() && self.src[self.pos + 1] == b'=' {
            self.pos += 2;
            self.col += 2;
            return Some(CppTok::C(Tok {
                kind: TokKind::Le,
                span: self.mk_span(2),
                text: "<=".to_string().into(),
            }));
        }
        if b == b'>' && self.pos + 1 < self.src.len() && self.src[self.pos + 1] == b'=' {
            self.pos += 2;
            self.col += 2;
            return Some(CppTok::C(Tok {
                kind: TokKind::Ge,
                span: self.mk_span(2),
                text: ">=".to_string().into(),
            }));
        }
        if b == b'&' && self.pos + 1 < self.src.len() && self.src[self.pos + 1] == b'&' {
            self.pos += 2;
            self.col += 2;
            return Some(CppTok::C(Tok {
                kind: TokKind::AndAnd,
                span: self.mk_span(2),
                text: "&&".to_string().into(),
            }));
        }
        if b == b'|' && self.pos + 1 < self.src.len() && self.src[self.pos + 1] == b'|' {
            self.pos += 2;
            self.col += 2;
            return Some(CppTok::C(Tok {
                kind: TokKind::OrOr,
                span: self.mk_span(2),
                text: "||".to_string().into(),
            }));
        }
        if b == b'*' && self.pos + 1 < self.src.len() && self.src[self.pos + 1] == b'=' {
            self.pos += 2;
            self.col += 2;
            return Some(CppTok::C(Tok {
                kind: TokKind::StarEq,
                span: self.mk_span(2),
                text: "*=".to_string().into(),
            }));
        }
        if b == b'/' && self.pos + 1 < self.src.len() && self.src[self.pos + 1] == b'=' {
            self.pos += 2;
            self.col += 2;
            return Some(CppTok::C(Tok {
                kind: TokKind::SlashEq,
                span: self.mk_span(2),
                text: "/=".to_string().into(),
            }));
        }
        if b == b'%' && self.pos + 1 < self.src.len() && self.src[self.pos + 1] == b'=' {
            self.pos += 2;
            self.col += 2;
            return Some(CppTok::C(Tok {
                kind: TokKind::PercentEq,
                span: self.mk_span(2),
                text: "%=".to_string().into(),
            }));
        }
        if b == b'^' && self.pos + 1 < self.src.len() && self.src[self.pos + 1] == b'=' {
            self.pos += 2;
            self.col += 2;
            return Some(CppTok::C(Tok {
                kind: TokKind::CaretEq,
                span: self.mk_span(2),
                text: "^=".to_string().into(),
            }));
        }
        if b == b'|' && self.pos + 1 < self.src.len() && self.src[self.pos + 1] == b'=' {
            self.pos += 2;
            self.col += 2;
            return Some(CppTok::C(Tok {
                kind: TokKind::PipeEq,
                span: self.mk_span(2),
                text: "|=".to_string().into(),
            }));
        }
        if b == b'&' && self.pos + 1 < self.src.len() && self.src[self.pos + 1] == b'=' {
            self.pos += 2;
            self.col += 2;
            return Some(CppTok::C(Tok {
                kind: TokKind::AmpEq,
                span: self.mk_span(2),
                text: "&=".to_string().into(),
            }));
        }
        if b == b'.' && self.pos + 1 < self.src.len() && self.src[self.pos + 1] == b'*' {
            // C++ 成员指针访问: `obj.*ptr_to_member`
            // `->*` 已被 `->` Arrow + `*` Star 组合表示, parser 端组合处理
            self.pos += 2;
            self.col += 2;
            return Some(CppTok::C(Tok {
                kind: TokKind::DotStar,
                span: self.mk_span(2),
                text: ".*".to_string().into(),
            }));
        }
        if b == b'.'
            && self.pos + 2 < self.src.len()
            && self.src[self.pos + 1] == b'.'
            && self.src[self.pos + 2] == b'.'
        {
            // ... 用于异常 catch (...), 变参模板, C 变参
            self.pos += 3;
            self.col += 3;
            return Some(CppTok::C(Tok {
                kind: TokKind::Ellipsis,
                span: self.mk_span(3),
                text: "...".to_string().into(),
            }));
        }
        // D65: C++ 的宽 / Unicode 字面量前缀属于字面量本身。必须在标识符分支之前
        // 检查，否则 `L'A'` / `u"A"` / `U'A'` / `u8'A'` 会被切成 Ident 加普通字面量。
        if matches!(b, b'L' | b'u' | b'U') {
            let mut j = self.pos + 1;
            // `u8` 后面可以是引号, 也可以是 raw 前缀 `R` (`u8R"…"` 是合法的一条
            // 字面量)。漏掉 `R` 这一支会把 `u8` 切成标识符、字面量另起一枚 token,
            // 于是 `const char s[] = u8R"(ab)"` 的声明符形状整个认错 (实测 dcc 给出
            // `sizeof s` = 8, 即指针而不是 `char[3]`)。
            let is_u8 = b == b'u'
                && j < self.src.len()
                && self.src[j] == b'8'
                && j + 1 < self.src.len()
                && matches!(self.src[j + 1], b'"' | b'\'' | b'R');
            if is_u8 {
                j += 1;
            }
            // D65/D66 [lex.string]/1 + [lex.raw]: 前缀与 raw 是正交的两维
            // (`uR"(…)"` / `LR"…"` / `UR"…"` / `u8R"…"`)。必须在“前缀 + 引号”那一支
            // **之前**分流: 否则 `R` 被当成前缀后的第一个标识符字符, 整条字面量拆成
            // `u` + `R"…"` 两个 token。
            if j < self.src.len()
                && self.src[j] == b'R'
                && j + 1 < self.src.len()
                && self.src[j + 1] == b'"'
            {
                // 词法位置移到 `R`, 让 raw 扫描器从它自己唯一的入口继续。
                let prefix_len = (j - self.pos) as u32;
                self.pos += prefix_len as usize;
                self.col += prefix_len;
                return self.lex_raw_string(
                    match (b, is_u8) {
                        (b'L', _) => crate::cpp::const_text::StrEncoding::Wide,
                        (b'U', _) => crate::cpp::const_text::StrEncoding::Char32,
                        (b'u', true) => crate::cpp::const_text::StrEncoding::Narrow,
                        (b'u', false) => crate::cpp::const_text::StrEncoding::Char16,
                        _ => unreachable!(),
                    },
                    is_u8,
                );
            }
            if j < self.src.len() && matches!(self.src[j], b'"' | b'\'') {
                let q = self.src[j];
                let literal_start = j;
                let mut k = j + 1;
                let mut terminated = false;
                while k < self.src.len() {
                    if self.src[k] == b'\\' && k + 1 < self.src.len() {
                        k += 2;
                        continue;
                    }
                    if self.src[k] == q {
                        k += 1;
                        terminated = true;
                        break;
                    }
                    if self.src[k] == b'\n' {
                        break;
                    }
                    k += 1;
                }
                if terminated {
                    let prefix_len = (literal_start - self.pos) as u32;
                    self.pos += prefix_len as usize;
                    self.col += prefix_len;
                    let start = self.pos;
                    self.pos = k;
                    self.col += (k - literal_start) as u32;
                    let token_len = (self.pos - start) as u32;
                    let text = std::str::from_utf8(&self.src[start..self.pos])
                        .unwrap_or("")
                        .to_string();
                    let kind = match (b, q) {
                        (b'L', b'"') => TokKind::WideStringLit,
                        (b'L', _) => TokKind::WideCharLit,
                        (b'u', b'"') if is_u8 => TokKind::U8StringLit,
                        (b'u', _) if is_u8 => TokKind::CharLit,
                        (b'u', b'"') => TokKind::Char16StringLit,
                        (b'u', _) => TokKind::Char16Lit,
                        (b'U', b'"') => TokKind::Char32StringLit,
                        (b'U', _) => TokKind::Char32Lit,
                        _ => unreachable!(),
                    };
                    return Some(CppTok::C(Tok {
                        kind,
                        span: self.mk_span(token_len),
                        text: text.into(),
                    }));
                }
            }
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = self.pos;
            while self.pos < self.src.len()
                && (self.src[self.pos].is_ascii_alphanumeric() || self.src[self.pos] == b'_')
            {
                self.pos += 1;
                self.col += 1;
            }
            let s = std::str::from_utf8(&self.src[start..self.pos]).unwrap_or("");
            let len = (self.pos - start) as u32;
            let span = self.mk_span(len);
            if let Some(kw) = CppKw::from_ident(s) {
                return Some(CppTok::Kw(kw, span));
            }
            // 也识别 C 关键字 (return, if, while, ...)
            if let Some(kind) = c_keyword_kind(s) {
                let tok = Tok {
                    kind,
                    span,
                    text: s.to_string().into(),
                };
                return Some(CppTok::C(tok));
            }
            let tok = Tok {
                kind: TokKind::Ident,
                span,
                text: s.to_string().into(),
            };
            return Some(CppTok::C(tok));
        }
        // [lex.ppnumber]: pp-number 除了以数字开头, 也可以以 `.` 紧跟数字开头
        // (`d > .0001` 这类省略整数部分的浮点字面量)。此前只认数字开头, `.0001`
        // 被切成 `Dot` + `Number`, `parse_primary` 认不下 `Dot` → 整条语句连同
        // 后续语句一起被语句级容错吞成 OpaqueStmt。
        // 上面的 `.*` (DotStar) 与 `...` (Ellipsis) 两条分支命中即 return, 且本分支
        // 要求 `.` 后紧跟**数字**, 所以 `a.b` / `a.*p` / `f(...)` 都不会落入; 把本
        // 分支排在它们之后只是额外保险, 真正的护栏是那个数字谓词。
        if b.is_ascii_digit()
            || (b == b'.'
                && self.pos + 1 < self.src.len()
                && self.src[self.pos + 1].is_ascii_digit())
        {
            // G4: 数字分隔符 - 扫描时允许 ' 作为分隔符
            let start = self.pos;
            while self.pos < self.src.len()
                && (self.src[self.pos].is_ascii_alphanumeric()
                    || self.src[self.pos] == b'.'
                    || self.src[self.pos] == b'\''
                    || self.src[self.pos] == b'p'
                    || self.src[self.pos] == b'P')
            {
                self.pos += 1;
                self.col += 1;
            }
            let len = (self.pos - start) as u32;
            let span = self.mk_span(len);
            let tok = Tok {
                kind: TokKind::Number,
                span,
                text: std::str::from_utf8(&self.src[start..self.pos])
                    .unwrap_or("")
                    .to_string()
                    .into(),
            };
            return Some(CppTok::C(tok));
        }
        // G1: Raw string literal R"delim(...)delim"
        // D65/D66: 只有**大写** `R` 是 raw 前缀。`r"x"` 在 C++ 里是标识符 `r` 后面跟
        // 一个字面量 (实测 g++: `error: 'r' was not declared in this scope`), 而小写
        // 也认会把非法源码静默编成合法字面量。
        if b == b'R' {
            // 检查是否有双引号紧跟着
            if self.pos + 1 < self.src.len() && self.src[self.pos + 1] == b'"' {
                return self.lex_raw_string(crate::cpp::const_text::StrEncoding::Narrow, false);
            }
        }
        if b == b'"' || b == b'\'' {
            let q = b;
            let start = self.pos;
            self.pos += 1;
            self.col += 1;
            while self.pos < self.src.len() && self.src[self.pos] != q {
                if self.src[self.pos] == b'\\' && self.pos + 1 < self.src.len() {
                    self.pos += 1;
                    self.col += 1;
                }
                self.pos += 1;
                self.col += 1;
            }
            if self.pos < self.src.len() {
                self.pos += 1;
                self.col += 1;
            }
            let len = (self.pos - start) as u32;
            let span = self.mk_span(len);
            let tok = Tok {
                kind: if q == b'"' {
                    TokKind::StringLit
                } else {
                    TokKind::CharLit
                },
                span,
                text: std::str::from_utf8(&self.src[start..self.pos])
                    .unwrap_or("")
                    .to_string()
                    .into(),
            };
            return Some(CppTok::C(tok));
        }
        self.pos += 1;
        self.col += 1;
        let kind = match b {
            b'(' => TokKind::LParen,
            b')' => TokKind::RParen,
            b'{' => TokKind::LBrace,
            b'}' => TokKind::RBrace,
            b'[' => TokKind::LBracket,
            b']' => TokKind::RBracket,
            b';' => TokKind::Semi,
            b',' => TokKind::Comma,
            b'?' => TokKind::Question,
            b'~' => TokKind::Tilde,
            b'.' => TokKind::Dot,
            b'&' => TokKind::Amp,
            b'*' => TokKind::Star,
            b'+' => TokKind::Plus,
            b'-' => TokKind::Minus,
            b'/' => TokKind::Slash,
            b'%' => TokKind::Percent,
            b'^' => TokKind::Caret,
            b'|' => TokKind::Pipe,
            b'!' => TokKind::Not,
            b'=' => TokKind::Assign,
            b'<' => TokKind::Lt,
            b'>' => TokKind::Gt,
            b':' => TokKind::Colon,
            _ => TokKind::Invalid,
        };
        let tok = Tok {
            kind,
            span: self.mk_span(1),
            text: (b as char).to_string().into(),
        };
        Some(CppTok::C(tok))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cpp_kw_recognized() {
        assert_eq!(CppKw::from_ident("class"), Some(CppKw::Class));
        assert_eq!(CppKw::from_ident("this"), Some(CppKw::This));
        assert_eq!(CppKw::from_ident("Foo"), None);
        // D161: [keyword.alt] GNU 下划线拼法 `__decltype` / `__decltype__` 必须
        // 归一到 CppKw::Decltype —— libstdc++ c++config.h 的
        // `typedef __decltype(0.0bf16) __bfloat16_t;` 靠此不被降级 Opaque。
        assert_eq!(CppKw::from_ident("decltype"), Some(CppKw::Decltype));
        assert_eq!(CppKw::from_ident("__decltype"), Some(CppKw::Decltype));
        assert_eq!(CppKw::from_ident("__decltype__"), Some(CppKw::Decltype));
    }
    #[test]
    fn cpp_lex_basic() {
        let mut lx = CppLexer::new(b"class Foo { public: int x; };", "t.cpp");
        let mut toks = vec![];
        while let Some(t) = lx.next_tok() {
            toks.push(t);
        }
        assert!(matches!(toks[0], CppTok::Kw(CppKw::Class, _)));
        assert!(matches!(
            toks[1],
            CppTok::C(Tok {
                kind: TokKind::Ident,
                ..
            })
        ));
        assert!(matches!(
            toks[2],
            CppTok::C(Tok {
                kind: TokKind::LBrace,
                ..
            })
        ));
        assert!(matches!(toks[3], CppTok::Kw(CppKw::Public, _)));
        assert!(matches!(
            toks[4],
            CppTok::C(Tok {
                kind: TokKind::Colon,
                ..
            })
        ));
    }
    #[test]
    fn cpp_lex_colon_colon() {
        let mut lx = CppLexer::new(b"Foo::bar", "t.cpp");
        let mut toks = vec![];
        while let Some(t) = lx.next_tok() {
            toks.push(t);
        }
        assert!(matches!(toks[1], CppTok::ColonColon(_)));
    }
    #[test]
    fn cpp_lex_line_comment_skipped() {
        let mut lx = CppLexer::new(b"// hi\nclass X;", "t.cpp");
        let t = lx.next_tok().unwrap();
        assert!(matches!(t, CppTok::Kw(CppKw::Class, _)));
    }
    #[test]
    fn cpp_lex_block_comment_skipped() {
        let mut lx = CppLexer::new(b"/* a\nb */ class X;", "t.cpp");
        let t = lx.next_tok().unwrap();
        assert!(matches!(t, CppTok::Kw(CppKw::Class, _)));
    }
    #[test]
    fn cpp_lex_arrow_ptr_member() {
        // this->n_ 应被识别为 this Kw, -> Tok(Arrow), n_ Ident
        let mut lx = CppLexer::new(b"this->n_", "t.cpp");
        let t0 = lx.next_tok().unwrap();
        let t1 = lx.next_tok().unwrap();
        let t2 = lx.next_tok().unwrap();
        assert!(matches!(t0, CppTok::Kw(CppKw::This, _)));
        assert!(matches!(
            t1,
            CppTok::C(Tok {
                kind: TokKind::Arrow,
                ..
            })
        ));
        assert!(matches!(
            t2,
            CppTok::C(Tok {
                kind: TokKind::Ident,
                ..
            })
        ));
    }
    #[test]
    fn cpp_lex_compound_assigns() {
        // + - * / % & | ^ << >> == != <= >= && ||
        // (这里每个字符后接 = 或复合, 不应误判 +=/-= 等等)
        let mut lx = CppLexer::new(b"+ - * / % & | ^ << >> == != <= >= && ||", "t.cpp");
        let expect = [
            TokKind::Plus,
            TokKind::Minus,
            TokKind::Star,
            TokKind::Slash,
            TokKind::Percent,
            TokKind::Amp,
            TokKind::Pipe,
            TokKind::Caret,
            TokKind::Shl,
            TokKind::Shr,
            TokKind::EqEq,
            TokKind::Ne,
            TokKind::Le,
            TokKind::Ge,
            TokKind::AndAnd,
            TokKind::OrOr,
        ];
        for k in expect.iter() {
            let t = lx.next_tok().unwrap();
            match t {
                CppTok::C(Tok { kind, .. }) => assert_eq!(&kind, k, "token mismatch"),
                _ => panic!("expected C tok, got {:?}", t),
            }
        }
    }
    #[test]
    fn cpp_lex_compound_assigns_with_eq() {
        // 单独验证 += -= *= /= %= &= |= ^= <<= >>=
        let mut lx = CppLexer::new(b"+=-=*=/=%=&=|=^=<<=>>=", "t.cpp");
        let expect = [
            TokKind::PlusEq,
            TokKind::MinusEq,
            TokKind::StarEq,
            TokKind::SlashEq,
            TokKind::PercentEq,
            TokKind::AmpEq,
            TokKind::PipeEq,
            TokKind::CaretEq,
            TokKind::ShlEq,
            TokKind::ShrEq,
        ];
        for k in expect.iter() {
            let t = lx.next_tok().unwrap();
            match t {
                CppTok::C(Tok { kind, .. }) => assert_eq!(&kind, k, "token mismatch"),
                _ => panic!("expected C tok, got {:?}", t),
            }
        }
    }
    #[test]
    fn cpp_lex_incr_decr() {
        let mut lx = CppLexer::new(b"i++ j--", "t.cpp");
        // i Ident
        assert!(matches!(
            lx.next_tok(),
            Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                ..
            }))
        ));
        // ++
        assert!(matches!(
            lx.next_tok(),
            Some(CppTok::C(Tok {
                kind: TokKind::PlusPlus,
                ..
            }))
        ));
        // j Ident
        assert!(matches!(
            lx.next_tok(),
            Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                ..
            }))
        ));
        // --
        assert!(matches!(
            lx.next_tok(),
            Some(CppTok::C(Tok {
                kind: TokKind::MinusMinus,
                ..
            }))
        ));
    }
    #[test]
    fn cpp_lex_ellipsis() {
        let mut lx = CppLexer::new(b"...", "t.cpp");
        assert!(matches!(
            lx.next_tok(),
            Some(CppTok::C(Tok {
                kind: TokKind::Ellipsis,
                ..
            }))
        ));
    }
    #[test]
    fn cpp_lex_raw_string() {
        // G1: Raw string with no delimiter R"(content)" —— D65/D66 起词法层
        // 规范化为普通 StringLit, 于是下游解析器无需认识第三种字符串形状。
        let mut lx = CppLexer::new(b"R\"(hello world)\"", "t.cpp");
        match lx.next_tok() {
            Some(CppTok::C(Tok {
                kind: TokKind::StringLit,
                text,
                ..
            })) => assert_eq!(text, "\"hello world\""),
            other => panic!("expected StringLit, got {:?}", other),
        }
    }
    #[test]
    fn cpp_lex_raw_string_delim() {
        // G1: Raw string with custom delimiter, 且内容里出现落单 `)"` ——
        // 收尾必须匹配 `)` + 定界符 + `"`, 不能见到 `)"` 就截断。
        let mut lx = CppLexer::new(b"R\"xy(a)\" )xy\"", "t.cpp");
        match lx.next_tok() {
            Some(CppTok::C(Tok {
                kind: TokKind::StringLit,
                text,
                ..
            })) => assert_eq!(text, "\"a)\" \""),
            other => panic!("expected StringLit, got {:?}", other),
        }
    }
    #[test]
    fn cpp_lex_raw_string_backslash_is_literal() {
        // [lex.raw]: r-char-seq 里 `\` 不参与转义, 规范化时写成 `\\`,
        // 下游解码回来仍是**一枚**反斜杠 (而不是把 `\n` 变成换行)。
        let mut lx = CppLexer::new(b"R\"(a\\nb)\"", "t.cpp");
        match lx.next_tok() {
            Some(CppTok::C(Tok {
                kind: TokKind::StringLit,
                text,
                ..
            })) => assert_eq!(text, "\"a\\\\nb\""),
            other => panic!("expected StringLit, got {:?}", other),
        }
        let units = crate::cpp::const_text::StrLexeme::new(
            crate::cpp::const_text::StrEncoding::Narrow,
            vec!["a\\\\nb".to_string()],
        )
        .units();
        assert_eq!(units, vec![b'a' as u32, b'\\' as u32, b'n' as u32, b'b' as u32, 0]);
    }
    #[test]
    fn cpp_lex_u8_string_prefix_is_its_own_token_kind() {
        // [lex.string]/13: C++17 的 `u8` 是独立前缀 (执行编码仍是 char, 但拼接
        // 时不能与 L/u/U 混)。词法层若把 `u8"a"` 折成普通 StringLit, 解析器就
        // 再也分不出 `"a" u8"b"` (合法) 与 `L"a" u8"b"` (非法)。
        let src = b"u8\"a\" u8R\"(b)\" u\"c\" U\"d\" L\"e\" \"f\"";
        let mut lx = CppLexer::new(src, "t.cpp");
        let mut kinds = Vec::new();
        while let Some(tok) = lx.next_tok() {
            if let CppTok::C(Tok { kind, .. }) = tok {
                kinds.push(kind);
            }
        }
        assert_eq!(
            kinds,
            vec![
                TokKind::U8StringLit,
                TokKind::U8StringLit,
                TokKind::Char16StringLit,
                TokKind::Char32StringLit,
                TokKind::WideStringLit,
                TokKind::StringLit,
            ]
        );
    }
    #[test]
    fn cpp_lex_number_with_separators() {
        // Number separators (C++14)
        let mut lx = CppLexer::new(b"1'000'000", "t.cpp");
        let t = lx.next_tok().unwrap();
        match t {
            CppTok::C(Tok {
                kind: TokKind::Number,
                text,
                ..
            }) => {
                assert_eq!(text, "1'000'000");
            },
            _ => panic!("expected Number, got {:?}", t),
        }
    }

    // ===== D51: 省略整数部分的浮点字面量 (`.` + 数字) 应是一整个 pp-number =====

    /// 把整段源码 tokenize 成 `(kind 调试名, 原始文本)` —— 本组测试只关心
    /// 「一个字面量到底被切成几个 token、文本逐字是什么」。
    fn lex_pairs(src: &[u8]) -> Vec<(String, String)> {
        let mut lx = CppLexer::new(src, "t.cpp");
        let mut out = vec![];
        while let Some(t) = lx.next_tok() {
            match t {
                CppTok::C(tok) => out.push((format!("{:?}", tok.kind), tok.text.to_string())),
                other => out.push((format!("{other:?}"), String::new())),
            }
        }
        out
    }

    /// 按出现顺序拼出所有数字 token 的文本, 失败时能直接看出差在哪一段。
    fn number_texts(src: &[u8]) -> String {
        lex_pairs(src)
            .into_iter()
            .filter(|(k, _)| k == "Number")
            .map(|(_, t)| t)
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn cpp_lex_leading_dot_float_is_one_number_token() {
        // [lex.ppnumber]: pp-number 可以以 `.` 紧跟数字开头。旧行为切成
        // `Dot` + `Number("0001")`, 使 `while (d > .0001);` 整条 do-while 降级。
        assert_eq!(number_texts(b"d > .0001"), ".0001");
        assert_eq!(number_texts(b"x = .5;"), ".5");
        assert_eq!(number_texts(b"v * .0001 < .00005"), ".0001 .00005");
        // 后缀 / 指数形态同样是一个 token (与有整数部分时一致)
        assert_eq!(number_texts(b"a = .5f; b = .5e1;"), ".5f .5e1");
    }

    #[test]
    fn cpp_lex_leading_dot_leaves_no_dot_token() {
        // 反向护栏: 条件里不得再出现 `Dot`, 否则 parser 会停在 `.` 上。
        let pairs = lex_pairs(b"while (d > .0001);");
        assert!(!pairs.iter().any(|(k, _)| k == "Dot"), "前导点字面量仍被切成 Dot: {pairs:?}");
    }

    #[test]
    fn cpp_lex_dot_ellipsis_dotstar_keep_priority() {
        // 风险面: 新分支必须排在 `...` / `.*` / 成员访问之后, 一条也不能被抢。
        let pairs = lex_pairs(b"void f(int n, ...);");
        assert!(pairs.iter().any(|(k, _)| k == "Ellipsis"), "`...` 被抢走: {pairs:?}");
        let pairs = lex_pairs(b"a = b.c;");
        assert!(pairs.iter().any(|(k, _)| k == "Dot"), "成员访问的 `.` 丢了: {pairs:?}");
        let pairs = lex_pairs(b"a = b .* p;");
        assert!(pairs.iter().any(|(k, _)| k == "DotStar"), "`.` + `*` 应仍是 DotStar: {pairs:?}");
        // `.` 后跟标识符 (即使标识符里含数字) 不得被当字面量
        assert_eq!(number_texts(b"x = a.v2;"), "");
        // 已有数字形态逐字不变
        assert_eq!(
            number_texts(b"a = 1.5; b = 0.5f; c = 3.; d = 0x1p2; e = 1'000'000;"),
            "1.5 0.5f 3. 0x1p2 1'000'000"
        );
    }
}
