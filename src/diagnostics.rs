// src/diagnostics.rs - 精准错误诊断
// 错误必须精确到"字符位置",且必须可修复。
// 每个 Diagnostic 携带 file/line/col/len,以及建议。
//
// 公共 API:
//   * GitHub 风格四段式 (默认): 错误首行 +  --> file:line:col + 源码行 + 指针
//   * Clang 风格 (--diagnostics-format=clang): 兼容 clang 的 caret 形态
//   * MSVC 风格 (--diagnostics-format=msvc): file(line,col): error E0001: msg
//   * vi 风格   (--diagnostics-format=vi)  : 仅首行,无 caret,适合编辑器
//   * SARIF     (--diagnostics-format=sarif): JSON 2.1.0, 供 IDE/工具消费
//
// 颜色控制 (-fdiagnostics-color={always,never,auto}):
//   * Always: 始终输出 ANSI 转义序列
//   * Never:  始终不输出
//   * Auto:   仅当 stderr 是 TTY 时输出 (use std::io::IsTerminal)

use std::fmt;
use std::sync::{OnceLock, RwLock};

/// 进程级文件名句柄（P1b 刀 8）。
///
/// `Span` 用 4 B 的 id 取代 16 B 的 `Arc<str>`：尺寸 32→16，所有带 `span`
/// 的 AST 变体跟着 −16。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileId(pub u32);

/// 文件名表（只追加）。
///
/// 名字用 `Box::leak` 变成 `&'static str`，因此 [`file_name`] 可以在不持有锁的
/// 情况下返回；表本身只在解析期被写。
#[derive(Default)]
struct FileTable {
    names: Vec<&'static str>,
    ids: std::collections::HashMap<&'static str, u32>,
}

fn file_table() -> &'static RwLock<FileTable> {
    static TABLE: OnceLock<RwLock<FileTable>> = OnceLock::new();
    TABLE.get_or_init(|| RwLock::new(FileTable::default()))
}

/// 把文件名驻留成 [`FileId`]；同一名字只会分配一次 id。
pub fn intern_file(file: &str) -> FileId {
    {
        let t = file_table().read().unwrap();
        if let Some(id) = t.ids.get(file) {
            return FileId(*id);
        }
    }
    let mut t = file_table().write().unwrap();
    if let Some(id) = t.ids.get(file) {
        return FileId(*id);
    }
    let leaked: &'static str = Box::leak(file.to_string().into_boxed_str());
    let id = t.names.len() as u32;
    t.names.push(leaked);
    t.ids.insert(leaked, id);
    FileId(id)
}

/// 由 [`FileId`] 取回文件名。未知 id 返回空串（不 panic：诊断路径不应在
/// 打印阶段炸掉）。
pub fn file_name(id: FileId) -> &'static str {
    let t = file_table().read().unwrap();
    t.names.get(id.0 as usize).copied().unwrap_or("")
}

#[derive(Clone, PartialEq, Eq)]
pub struct Span {
    pub file_id: FileId,
    pub line: u32, // 1-based
    pub col: u32,  // 1-based
    pub len: u32,  // 字节长度,1-based
}

impl fmt::Debug for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Span")
            .field("file", &file_name(self.file_id))
            .field("line", &self.line)
            .field("col", &self.col)
            .field("len", &self.len)
            .finish()
    }
}

impl Span {
    /// 文件名（驻留表保证同一 id 恒等于同一字符串）。
    pub fn file(&self) -> &'static str {
        file_name(self.file_id)
    }
    pub fn point(file: &str, line: u32, col: u32) -> Self {
        Self {
            file_id: intern_file(file),
            line,
            col,
            len: 1,
        }
    }
    pub fn range(file: &str, line: u32, col: u32, len: u32) -> Self {
        Self {
            file_id: intern_file(file),
            line,
            col,
            len,
        }
    }
    /// Convenience method for tests/mockups
    pub fn unknown() -> Self {
        Self::point("", 0, 0)
    }
    /// Deprecated alias for Span::unknown()
    #[deprecated(note = "Use Span::unknown() instead")]
    pub fn dummy() -> Self {
        Self::unknown()
    }
    pub fn merge(self, other: Span) -> Span {
        debug_assert_eq!(self.file_id, other.file_id);
        Span {
            file_id: self.file_id,
            line: self.line,
            col: self.col,
            len: self.len + other.len,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Note,
}

#[derive(Debug, Clone)]
pub struct Diagnostic {
    pub sev: Severity,
    pub code: &'static str, // e.g. "E0001"
    pub msg: String,
    pub span: Span,
    pub hint: Option<String>,
    pub source_line: Option<String>, // 该行的源码
}

impl Diagnostic {
    pub fn err(code: &'static str, msg: impl Into<String>, span: Span) -> Self {
        Self {
            sev: Severity::Error,
            code,
            msg: msg.into(),
            span,
            hint: None,
            source_line: None,
        }
    }
    pub fn warn(code: &'static str, msg: impl Into<String>, span: Span) -> Self {
        Self {
            sev: Severity::Warning,
            code,
            msg: msg.into(),
            span,
            hint: None,
            source_line: None,
        }
    }
    /// 🔴 `D828`：note 级别那一族的第一位读者（gcc 在未声明标识符那一句后面伴的
    /// `note: each undeclared identifier is reported only once …`）。
    pub fn note(code: &'static str, msg: impl Into<String>, span: Span) -> Self {
        Self {
            sev: Severity::Note,
            code,
            msg: msg.into(),
            span,
            hint: None,
            source_line: None,
        }
    }
    /// 通用构造函数：支持动态严重级别（模块化提取的 emit/abi 代码使用）。
    ///
    /// 与 `err`/`warn` 的区别在于严重级别由调用方给定，且 span 可选
    /// （无位置信息时退化为 `file:"" line:0`，各渲染器会跳过 caret 段）。
    pub fn new(sev: Severity, msg: &str, span: Option<Span>) -> Self {
        Self {
            sev,
            code: "E0500",
            msg: msg.to_string(),
            span: span.unwrap_or_else(|| Span::point("", 0, 0)),
            hint: None,
            source_line: None,
        }
    }
    /// 返回一个带 [code] 的简短严重性标签
    pub fn sev_tag(&self) -> String {
        let s = match self.sev {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Note => "note",
        };
        format!("{}[{}]", s, self.code)
    }
    pub fn with_hint(mut self, h: impl Into<String>) -> Self {
        self.hint = Some(h.into());
        self
    }
    pub fn with_source(mut self, line: String) -> Self {
        self.source_line = Some(line);
        self
    }
}

// 颜色 / 格式 配置

/// 颜色策略 (--diagnostics-color / -fdiagnostics-color=)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorPolicy {
    /// 始终输出 ANSI 转义序列
    Always,
    /// 始终不输出
    Never,
    /// 仅当 stderr 是 TTY 时输出 (默认)
    Auto,
}

impl ColorPolicy {
    /// 按当前 stderr 的 TTY 状态求值 Auto 分支
    pub fn resolve(self) -> bool {
        match self {
            ColorPolicy::Always => true,
            ColorPolicy::Never => false,
            ColorPolicy::Auto => {
                // std::io::stderr().is_terminal() 在 unix 与 windows 都可用
                std::io::IsTerminal::is_terminal(&std::io::stderr())
            },
        }
    }
    pub fn from_arg(s: &str) -> Result<Self, String> {
        match s {
            "always" => Ok(ColorPolicy::Always),
            "never" => Ok(ColorPolicy::Never),
            "auto" => Ok(ColorPolicy::Auto),
            other => Err(format!(
                "invalid -fdiagnostics-color value: {} (expected always|never|auto)",
                other
            )),
        }
    }
}

/// 输出格式 (--diagnostics-format / -fdiagnostics-format=)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatStyle {
    /// 默认 GitHub 风格: error[E0001]: ...  + caret 指针
    Github,
    /// Clang 风格: error: ...  + caret
    Clang,
    /// MSVC 风格: file(line,col): error E0001: ...
    Msvc,
    /// vi 风格: 仅单行,无 caret
    Vi,
    /// SARIF 2.1.0 JSON (写到 stderr 末尾追加换行)
    Sarif,
}

impl FormatStyle {
    pub fn from_arg(s: &str) -> Result<Self, String> {
        match s {
            "github" => Ok(FormatStyle::Github),
            "clang" => Ok(FormatStyle::Clang),
            "msvc" => Ok(FormatStyle::Msvc),
            "vi" => Ok(FormatStyle::Vi),
            "sarif" => Ok(FormatStyle::Sarif),
            other => Err(format!(
                "invalid -fdiagnostics-format value: {} \
                 (expected github|clang|msvc|vi|sarif)",
                other
            )),
        }
    }
}

/// 诊断配置: 颜色策略 + 输出格式 + 模板树开关
#[derive(Debug, Clone, Copy)]
pub struct DiagnosticsConfig {
    pub color: ColorPolicy,
    pub format: FormatStyle,
    pub show_template_tree: bool,
}

impl Default for DiagnosticsConfig {
    fn default() -> Self {
        Self {
            color: ColorPolicy::Auto,
            format: FormatStyle::Github,
            show_template_tree: false,
        }
    }
}

// GitHub 风格（默认）
//
// 格式:
// ```text
// error[E0001]: expected ';', got '{'
//   --> main.c:3:12
//    3 |   return x {
//                 ^
//   hint: did you mean ';'?
// ```

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // 第一行: error[E0001]: msg
        writeln!(f, "{}: {}", self.sev_tag(), self.msg)?;

        if self.span.line > 0 {
            // 第二行:   --> file:line:col
            writeln!(f, "  --> {}:{}:{}", self.span.file(), self.span.line, self.span.col)?;

            if let Some(src) = &self.source_line {
                let line_no = self.span.line;
                let line_digits = format!("{}", line_no).len();
                let gutter_w = 4usize.max(line_digits + 1); // 至少 4 列，含 1 前导空格

                // 源码行: "   3 |   return x {" (注意 | 后无空格,与历史 snapshot 一致)
                writeln!(f, "{:>width$} |{}", line_no, src, width = gutter_w)?;

                // 指针行: "     |   ^^^" (| 后有空格对齐)
                let col_offset = (self.span.col as usize).saturating_sub(1);
                let caret = "^".repeat(self.span.len.max(1) as usize);
                writeln!(
                    f,
                    "{:>width$} | {}{}",
                    "",
                    " ".repeat(col_offset),
                    caret,
                    width = gutter_w
                )?;
            }
        }

        if let Some(h) = &self.hint {
            write!(f, "  hint: {}", h)?;
        }
        Ok(())
    }
}

// 格式化器

/// GitHub 风格首行标签 (无 ANSI)
fn gh_first_line(d: &Diagnostic) -> String {
    format!("{}: {}", d.sev_tag(), d.msg)
}

/// Clang 风格首行:  `error: msg`
fn clang_first_line(d: &Diagnostic) -> String {
    let s = match d.sev {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Note => "note",
    };
    format!("{}: {}", s, d.msg)
}

/// MSVC 风格首行:  `file(line,col): error E0001: msg`
fn msvc_first_line(d: &Diagnostic) -> String {
    let s = match d.sev {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Note => "note",
    };
    if d.span.line > 0 {
        format!("{}({},{}): {} {}: {}", d.span.file(), d.span.line, d.span.col, s, d.code, d.msg)
    } else {
        format!("{} {}: {}", s, d.code, d.msg)
    }
}

/// vi 风格首行:  `file:line:col: error[E0001]: msg`
fn vi_first_line(d: &Diagnostic) -> String {
    if d.span.line > 0 {
        format!("{}:{}:{}: {}", d.span.file(), d.span.line, d.span.col, gh_first_line(d))
    } else {
        format!("{}: {}", d.span.file(), gh_first_line(d))
    }
}

/// 共享源码 + caret 区段（GitHub/Clang 共用）
///
/// 注: 为与历史 snapshot 保持一致,源码行使用 `gutter_num |src` 形式
/// (| 后无空格);指针行使用 `gutter_sp |      ^^` 形式 (| 后有空格对齐)。
///
/// 当 source_line 缺失时(例如 Driver 直接构造的 E0300 错误,未走
/// enrich_diags 补全),不输出任何附加行;位置行 `  -->` 由 render()
/// 单独负责,避免出现两条 `-->` 行。
fn source_caret_block(d: &Diagnostic) -> String {
    if d.span.line == 0 {
        return String::new();
    }
    let src = match &d.source_line {
        Some(s) => s,
        None => return String::new(),
    };
    let mut out = String::new();
    let line_no = d.span.line;
    let line_digits = format!("{}", line_no).len();
    let gutter_w = 4usize.max(line_digits + 1);
    out.push_str(&format!("{:>width$} |{}\n", line_no, src, width = gutter_w));
    // 列号钳制: 防止宏展开产生的列号超出源码行长度
    let src_len = src.len();
    let col_offset = (d.span.col as usize).saturating_sub(1).min(src_len);
    let caret_len = (d.span.len.max(1) as usize)
        .min(src_len.saturating_sub(col_offset))
        .max(1);
    let caret = "^".repeat(caret_len);
    out.push_str(&format!(
        "{:>width$} | {}\n",
        "",
        " ".repeat(col_offset) + &caret,
        width = gutter_w
    ));
    out
}

/// 共享 hint 尾巴
fn hint_tail(d: &Diagnostic) -> String {
    match &d.hint {
        Some(h) => format!("  hint: {}\n", h),
        None => String::new(),
    }
}

/// 按 FormatStyle 渲染一个 diagnostic 为单条字符串
pub fn render(d: &Diagnostic, fmt: FormatStyle) -> String {
    match fmt {
        FormatStyle::Github => {
            // 与原 fmt::Display 一致
            let mut s = format!("{}: {}\n", d.sev_tag(), d.msg);
            if d.span.line > 0 {
                s.push_str(&format!("  --> {}:{}:{}\n", d.span.file(), d.span.line, d.span.col));
                s.push_str(&source_caret_block(d));
            }
            s.push_str(&hint_tail(d));
            s
        },
        FormatStyle::Clang => {
            let mut s = format!("{}\n", clang_first_line(d));
            if d.span.line > 0 {
                s.push_str(&source_caret_block(d));
            }
            s.push_str(&hint_tail(d));
            s
        },
        FormatStyle::Msvc => {
            format!("{}\n", msvc_first_line(d))
        },
        FormatStyle::Vi => {
            format!("{}\n", vi_first_line(d))
        },
        FormatStyle::Sarif => {
            // 单条 diagnostic 在 SARIF 模式由 render_sarif 统一处理
            String::new()
        },
    }
}

// SARIF 2.1.0 输出

/// 把一组 diagnostic 渲染为 SARIF 2.1.0 JSON 字符串
pub fn render_sarif(diags: &[Diagnostic]) -> String {
    let mut results = String::new();
    for (i, d) in diags.iter().enumerate() {
        if i > 0 {
            results.push_str(",\n");
        }
        results.push_str(&sarif_result(d));
    }
    format!(
        r#"{{
  "$schema": "https://schemastore.azurewebsites.net/schemas/json/sarif-2.1.0.json",
  "version": "2.1.0",
  "runs": [
    {{
      "tool": {{
        "driver": {{
          "name": "dcc",
          "version": "{ver}",
          "informationUri": "https://github.com/dcc/dcc"
        }}
      }},
      "results": [
        {results}
      ]
    }}
  ]
}}
"#,
        ver = env!("CARGO_PKG_VERSION"),
        results = if results.is_empty() { " ".to_string() } else { results },
    )
}

fn sarif_level(d: &Diagnostic) -> &'static str {
    match d.sev {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Note => "note",
    }
}

fn sarif_escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            },
            c => out.push(c),
        }
    }
    out
}

fn sarif_result(d: &Diagnostic) -> String {
    let level = sarif_level(d);
    let code = sarif_escape_json(d.code);
    let msg = sarif_escape_json(&d.msg);
    let file = sarif_escape_json(d.span.file());
    let hint_part = match &d.hint {
        Some(h) => format!(",\n      \"properties\": {{\"hint\": \"{}\"}}", sarif_escape_json(h)),
        None => String::new(),
    };
    if d.span.line > 0 {
        format!(
            r#"    {{
      "ruleId": "{code}",
      "level": "{level}",
      "message": {{ "text": "{msg}" }},
      "locations": [
        {{
          "physicalLocation": {{
            "artifactLocation": {{ "uri": "{file}" }},
            "region": {{
              "startLine": {line},
              "startColumn": {col},
              "endColumn": {end_col}
            }}
          }}
        }}
      ]{hint}
    }}"#,
            code = code,
            level = level,
            msg = msg,
            file = file,
            line = d.span.line,
            col = d.span.col.max(1),
            end_col = d
                .span
                .col
                .saturating_sub(1)
                .saturating_add(d.span.len.max(1))
                .max(1),
            hint = hint_part,
        )
    } else {
        format!(
            r#"    {{
      "ruleId": "{code}",
      "level": "{level}",
      "message": {{ "text": "{msg}" }}{hint}
    }}"#,
            code = code,
            level = level,
            msg = msg,
            hint = hint_part,
        )
    }
}

// 模板树 (-fdiagnostics-show-template-tree)
//
// 简单 C 前端没有真实模板;语义上为占位实现: 当开关开启且 msg 含
// 尖括号嵌套（形如 `Foo<int, Bar<float>>`）时,在 hint 后面追加一个
// 折叠视图,展示每个层级的类型参数。

/// 返回附加的模板树展示,空串表示无需展示
pub fn template_tree_tail(d: &Diagnostic) -> String {
    if !looks_like_template(&d.msg) {
        return String::new();
    }
    let tree = build_template_tree(&d.msg);
    format!(
        "  template-tree:\n{}\n",
        tree.lines()
            .map(|l| format!("    {}", l))
            .collect::<Vec<_>>()
            .join("\n")
    )
}

fn looks_like_template(s: &str) -> bool {
    // 简易启发: 含 `Name<` 且 `<` 配对闭合
    if !s.contains('<') {
        return false;
    }
    let mut depth = 0i32;
    for c in s.chars() {
        match c {
            '<' => depth += 1,
            '>' => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            },
            _ => {},
        }
    }
    depth == 0
}

fn build_template_tree(s: &str) -> String {
    // 找到第一个 `<`,把前面的名字当作根,后面按层级缩进展开
    let Some(open) = s.find('<') else {
        return s.to_string();
    };
    let root = s[..open].trim();
    let rest = &s[open + 1..];
    // 找匹配 `>`: 简单深度计数
    let mut depth = 1i32;
    let mut close = rest.len();
    for (i, c) in rest.char_indices() {
        match c {
            '<' => depth += 1,
            '>' => {
                depth -= 1;
                if depth == 0 {
                    close = i;
                    break;
                }
            },
            _ => {},
        }
    }
    let inside = &rest[..close];
    let args = split_top_level_commas(inside);
    let mut out = String::new();
    out.push_str(&format!("{}<", root));
    for (i, arg) in args.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        if looks_like_template(arg) {
            out.push('\n');
            for l in build_template_tree(arg).lines() {
                out.push_str(&format!("  {}", l));
                out.push('\n');
            }
            // 去掉末尾多出的换行
            while out.ends_with('\n') && out.ends_with("  \n") {
                out.pop();
            }
        } else {
            out.push_str(arg.trim());
        }
    }
    out.push('>');
    out
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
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
    out.push(&s[start..]);
    out
}

// 终端输出

/// 旧 print() 入口保持不变：默认 GitHub + Always 颜色
impl Diagnostic {
    pub fn print(&self) {
        let cfg = DiagnosticsConfig {
            color: ColorPolicy::Always,
            format: FormatStyle::Github,
            show_template_tree: false,
        };
        self.print_with(&cfg);
    }

    /// 按 cfg 渲染并写到 stderr
    pub fn print_with(&self, cfg: &DiagnosticsConfig) {
        self.print_with_kind(cfg, false)
    }

    /// `D758`：连着第二枚同位置同句时，gcc 只重交「句子 + 位置」那一档，不重贴源码与 caret
    /// （实测 `int k = 2; int arr[k][k];` ⇒ 两句 `1:16 variably modified ‘arr’ at file scope`、
    /// caret 段只一份）。
    pub fn print_head_only_with(&self, cfg: &DiagnosticsConfig) {
        self.print_with_kind(cfg, true)
    }

    fn print_with_kind(&self, cfg: &DiagnosticsConfig, head_only: bool) {
        let use_color = cfg.color.resolve();
        if cfg.format == FormatStyle::Sarif {
            // SARIF 模式: 调用方统一收集所有 diagnostic 然后 render_sarif
            // 这里对单条调用走 eprintln 一条 SARIF result 包络 (兼容单条)
            let s = render_sarif(std::slice::from_ref(self));
            eprintln!("{}", s.trim_end());
            return;
        }
        let mut text = render(self, cfg.format);
        if cfg.show_template_tree {
            text.push_str(&template_tree_tail(self));
        }
        if head_only {
            text = d758_head_text(&text, cfg.format == FormatStyle::Github);
        }
        if !use_color {
            eprint!("{}", text);
            return;
        }
        // 上色: 第一行 sev_tag 染色,caret 行染色
        let sev_color = match self.sev {
            Severity::Error => "\x1b[1;31m",
            Severity::Warning => "\x1b[1;33m",
            Severity::Note => "\x1b[1;36m",
        };
        let bold = "\x1b[1m";
        let cyan = "\x1b[1;36m";
        let reset = "\x1b[0m";
        let mut out = String::new();
        // 首行
        if let Some(idx) = text.find('\n') {
            out.push_str(sev_color);
            out.push_str(bold);
            out.push_str(&text[..idx]);
            out.push_str(reset);
            out.push('\n');
            let rest = &text[idx + 1..];
            // caret 行 (含 `^`) 染色
            for line in rest.split_inclusive('\n') {
                if line.contains('^') && !line.contains("hint:") {
                    out.push_str(sev_color);
                    out.push_str(line);
                    out.push_str(reset);
                } else if line.contains("hint:") || line.contains(" --> ") {
                    out.push_str(cyan);
                    out.push_str(line);
                    out.push_str(reset);
                } else if line.contains(" | ") {
                    out.push_str(bold);
                    out.push_str(line);
                    out.push_str(reset);
                } else {
                    out.push_str(line);
                }
            }
        } else {
            out.push_str(sev_color);
            out.push_str(bold);
            out.push_str(&text);
            out.push_str(reset);
        }
        eprint!("{}", out);
    }
}

/// 对诊断去重: (相同 code + file + line + col + len + msg) 只保留第一条
fn dedup_diags(diags: &[Diagnostic]) -> Vec<Diagnostic> {
    use std::collections::HashSet;
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(diags.len());
    for d in diags {
        let key = (d.code, d.span.file(), d.span.line, d.span.col, d.span.len, d.msg.as_str());
        if seen.insert(key) {
            out.push(d.clone());
        }
    }
    out
}

/// `D758` 的键那一格：**code + 文件 + 行 + 列 + 长度 + 句文本** —— 与上面那枚去重键同一条规则，
/// 只是本站要的是「连着同位置同句」那一档的**形状**，不是把它丢掉。
fn d758_key(d: &Diagnostic) -> String {
    format!(
        "{}\u{1}{}\u{1}{}\u{1}{}\u{1}{:?}\u{1}{}",
        d.code,
        d.span.file(),
        d.span.line,
        d.span.col,
        d.span.len,
        d.msg
    )
}

/// `D758` 的那一格：**Error** 不再「丢」，改成「连着同一枚位置、同一句 ⇒ 只交头」——
/// gcc 实测两句都交、caret 段只贴一份（`int k = 2; int arr[k][k];` ⇒ 两枚维度各一问，
/// 位置与句子逐字相同）。Warning/Note 维持上面那枚去重（错误风暴上限那一格靠它）。
fn d758_render_plan(diags: &[Diagnostic]) -> Vec<(Diagnostic, bool)> {
    use std::collections::HashSet;
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<(Diagnostic, bool)> = Vec::with_capacity(diags.len());
    let mut prev: Option<String> = None;
    for d in diags {
        let key = d758_key(d);
        if matches!(d.sev, Severity::Error) {
            let head_only = prev.as_deref() == Some(key.as_str());
            prev = Some(key);
            out.push((d.clone(), head_only));
            continue;
        }
        if seen.insert(key.clone()) {
            out.push((d.clone(), false));
        }
        prev = Some(key);
    }
    out
}

/// `D758` 的截断那一格：`Github` 那一档留两行（句子 + ` --> ` 位置），其余格式位置已在首行 ⇒ 留一行。
fn d758_head_text(text: &str, two_lines: bool) -> String {
    text.split_inclusive('\n')
        .take(if two_lines { 2 } else { 1 })
        .collect()
}

/// 错误风暴上限: 单次编译最多输出 50 条警告, 超出时抑制并提示;
/// 错误 (Error) 永远不被抑制, 确保用户始终能看到全部编译错误。
const MAX_DIAGS: usize = 50;

/// 把一组 diagnostic 按 cfg 输出到 stderr
pub fn print_all(diags: &[Diagnostic], cfg: &DiagnosticsConfig) {
    if cfg.format == FormatStyle::Sarif {
        eprintln!("{}", render_sarif(&dedup_diags(diags)).trim_end());
        return;
    }
    let mut warning_count = 0;
    let mut suppressed = 0;
    for (d, head_only) in d758_render_plan(diags) {
        if matches!(d.sev, Severity::Warning) {
            warning_count += 1;
            if warning_count > MAX_DIAGS {
                suppressed += 1;
                continue;
            }
        }
        if head_only {
            d.print_head_only_with(cfg);
        } else {
            d.print_with(cfg);
        }
    }
    if suppressed > 0 {
        eprintln!("error: too many warnings, suppressing {} more", suppressed);
    }
}

/// 填充诊断信息的 source_line 字段
///
/// 当 span.file 与主文件不同时, 尝试从磁盘读取对应源文件
/// 提取该行的源码文本。`base_dir` 用于解析相对路径。
pub fn enrich_diags(
    diags: &mut [Diagnostic],
    src: &[u8],
    _file_name: &str,
    base_dir: Option<&std::path::Path>,
) {
    let main_text = std::str::from_utf8(src).unwrap_or("");
    let main_lines: Vec<&str> = main_text.lines().collect();
    // 缓存: 源文件路径 -> 行文本 (避免重复读磁盘).
    // remap 后 span.line 已是源文件行号 (主文件同样), 因此主文件也
    // 从磁盘读取源文本; 磁盘读取失败时 (如 stdin 输入) 回退到
    // main_lines (预处理输出, 与 remap 未命中场景保持同源).
    let mut file_cache: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    for d in diags.iter_mut() {
        if d.span.line == 0 {
            continue;
        }
        let file_str: &str = d.span.file();
        if !file_cache.contains_key(file_str) {
            let tried_paths = [
                base_dir.map(|b| b.join(file_str)),
                Some(std::path::PathBuf::from(file_str)),
            ];
            let mut found: Option<Vec<String>> = None;
            for p in tried_paths.into_iter().flatten() {
                if let Ok(content) = std::fs::read_to_string(&p) {
                    found = Some(content.lines().map(|s| s.to_string()).collect());
                    break;
                }
            }
            file_cache.insert(file_str.to_string(), found.unwrap_or_default());
        }
        let lines_vec = file_cache.get(file_str).unwrap();
        let total = lines_vec.len();
        if total == 0 {
            // 磁盘源文件不可得 (stdin / 预处理输出): 回退到 main_lines,
            // 此时 span.line 为预处理输出行号, 行文本与其同源, 不 clamp.
            let idx = (d.span.line as usize).saturating_sub(1);
            if d.source_line.is_none() {
                if let Some(line) = main_lines.get(idx) {
                    d.source_line = Some(line.to_string());
                }
            }
            continue;
        }
        // Clamp 行号: span 行号超过文件实际行数时 (常见于宏展开 /
        // 缓存回放造成的行号虚高), 回落到文件末尾行. 这样用户至少
        // 看到真实存在的文件和行号, 而不是 "sched.h:169110".
        let idx = (d.span.line as usize).saturating_sub(1);
        if idx >= total {
            d.span.line = total as u32;
        }
        if d.source_line.is_some() {
            continue;
        }
        let idx2 = (d.span.line as usize).saturating_sub(1);
        if let Some(line) = lines_vec.get(idx2) {
            d.source_line = Some(line.clone());
        }
    }
}

// ============================================================================
// 编译器自身的资源失败: 把「静默被杀」变成「带现场的诊断」 (债务 D321)
// ============================================================================
//
// D321 的现场是 `rc=137`, **stderr 一行都没有** —— 进程被 OOM killer 收掉, 事后只
// 能知道「失败了」。同一条路径在地址空间受限 (`ulimit -v`) 时会走到 Rust 的分配失败
// 处理, 打的也只有一句 `memory allocation of 15206 bytes failed`: 一句**既不知道在
// 哪个阶段、也不知道在算哪一枚构造**的话。定位不了就等于修不了, 所以这里补两件事:
//
// 1. [`note_current_work`] —— 编译器把手上那件具体的工作登记在**唯一一处**。
// 2. [`ReportingAllocator`] —— 分配失败时, 用那处登记的话 + 请求的字节数打一条
//    `error[E1137]`, 然后再 abort。
//
// 为什么是包一层 `GlobalAlloc` 而不是 `std::alloc::set_alloc_error_hook`: 后者在本仓
// 使用的 stable 工具链上仍属未稳定特性 (`alloc_error_hook`, #51245), 而本条要求的是
// stable 构建下的行为。包分配器的代价只有每串分配一次空指针比较。
//
// 刻意**不**把它做成「内存用量上限」: 上限只能把 OOM 换成另一种失败, 而 D321 的修法
// 本体是「让失控的那条规则终止」(见 `TplResolver::minted_body_local_types`); 这里只
// 负责让失败可读。

use std::alloc::{GlobalAlloc, Layout, System};
use std::fmt::Write as _;
use std::io::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// 登记的工作按字节存, 不用 `String`: 失败现场**不许再分配** (见
/// [`report_allocation_failure`]), 而 `Mutex<Option<String>>` 在读取时要 `clone` 一次。
const WORK_CAP: usize = 512;

struct WorkBuf {
    bytes: [u8; WORK_CAP],
    len: usize,
}

impl Default for WorkBuf {
    fn default() -> Self {
        Self {
            bytes: [0; WORK_CAP],
            len: 0,
        }
    }
}

/// 编译器此刻在做的那件具体工作 (例: `instantiating class template '__dcc_template_vec_…'`)。
///
/// 为什么是**进程级**而不是 thread-local: 编译主体跑在 `main.rs` 另起的大栈线程上, 而
/// 分配失败可能落在任何一次分配上; thread-local 会让现场读到一个空串 —— 那正是本条要
/// 消除的「什么都没写」。
static CURRENT_WORK: Mutex<WorkBuf> = Mutex::new(WorkBuf {
    bytes: [0; WORK_CAP],
    len: 0,
});

/// 登记当前工作。调用方拼一句**能指回源码构造**的短语。
///
/// 成本: 一次无竞争锁 + 至多 512 字节的 memcpy。只在「粒度足够定位、又不至于每个
/// 表达式调一次」的边界上调用 (阶段入口 / 实例化工作表每一项), 不放热路径。
pub fn note_current_work(work: &str) {
    let bytes = work.as_bytes();
    let n = bytes.len().min(WORK_CAP);
    // 中毒也照写: 登记现场这件事不值得因为别处 panic 就永久失灵。
    let mut slot = match CURRENT_WORK.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    slot.bytes[..n].copy_from_slice(&bytes[..n]);
    slot.len = n;
}

/// 当前工作的字符串形态; 没登记过时给出明确的「未登记」而不是空串。
pub fn current_work() -> String {
    let mut buf = [0u8; WORK_CAP];
    let n = current_work_bytes(&mut buf);
    match std::str::from_utf8(&buf[..n]) {
        Ok(s) => s.to_string(),
        Err(_) => "<compiler work unreadable>".to_string(),
    }
}

/// 把登记的工作抄进调用方给的栈缓冲, 返回字节数。**不分配**。
fn current_work_bytes(out: &mut [u8]) -> usize {
    let slot = match CURRENT_WORK.try_lock() {
        Ok(g) => g,
        // OOM 路径上绝不阻塞 (锁被别人持有时直接说清楚, 而不是等一个可能永远不会来的
        // 唤醒 —— 持锁线程同样可能在这一次分配上死掉)。
        Err(_) => return 0,
    };
    let n = slot.len.min(out.len());
    out[..n].copy_from_slice(&slot.bytes[..n]);
    n
}

/// 包裹 `System` 的全局分配器: 唯一的新增行为是「分配失败时把现场说清楚」。
pub struct ReportingAllocator;

unsafe impl GlobalAlloc for ReportingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        crate::bigalloc::note(layout.size());
        let p = unsafe { System.alloc(layout) };
        if p.is_null() {
            report_allocation_failure(layout.size());
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        crate::bigalloc::note(new_size);
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if p.is_null() {
            report_allocation_failure(new_size);
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        crate::bigalloc::note(layout.size());
        let p = unsafe { System.alloc_zeroed(layout) };
        if p.is_null() {
            report_allocation_failure(layout.size());
        }
        p
    }
}

/// 装上线。`#[global_allocator]` 只对**链接本库的可执行文件**生效 (`dcc` / 测试二进制),
/// 这也是 D321 需要的覆盖面: 失控正是发生在编译器进程里。
#[global_allocator]
static DCC_ALLOCATOR: ReportingAllocator = ReportingAllocator;

/// 已经在报一次失败 —— 报的过程本身又失败时必须立刻收手, 否则就是无限递归。
static REPORTING_OOM: AtomicBool = AtomicBool::new(false);

/// 分配失败出口: 打一条带现场的 `error[E1137]` 后 abort。
///
/// 全程**不分配**: 消息在栈上的固定缓冲区里格式化, `work` 从静态登记表 memcpy 出来。
/// 地址空间已经被榨干的那一刻, 任何一次堆分配都可能再次失败 —— 若走 `format!`/`String`
/// 就会递归回本函数, 现场又被抹掉。
fn report_allocation_failure(size: usize) -> ! {
    if REPORTING_OOM.swap(true, Ordering::SeqCst) {
        // 二次失败: 少一句好过错一句。
        std::process::abort();
    }
    let mut work_buf = [0u8; WORK_CAP];
    let n = current_work_bytes(&mut work_buf);
    let work = std::str::from_utf8(&work_buf[..n]).unwrap_or("<no compiler work recorded>");
    let mut out = [0u8; 1024];
    let len = {
        let mut w = StackWriter {
            buf: &mut out,
            pos: 0,
        };
        let _ = write!(
            w,
            "dcc: fatal error[E1137]: compiler ran out of memory allocating {size} bytes while {work}\n\
             dcc: note: unbounded resource use **inside the compiler**, not a source error; \
             this class of defect is tracked as debt D321.\n"
        );
        w.pos
    };
    let _ = std::io::stderr().write_all(&out[..len]);
    std::process::abort()
}

/// 只在栈上写, 装不下就静默截断 (现场半句话也比没现场强)。
struct StackWriter<'a> {
    buf: &'a mut [u8],
    pos: usize,
}

impl fmt::Write for StackWriter<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let room = self.buf.len() - self.pos;
        let n = s.len().min(room);
        self.buf[self.pos..self.pos + n].copy_from_slice(&s.as_bytes()[..n]);
        self.pos += n;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Diagnostic {
        Diagnostic::err("E0001", "expected ';'", Span::point("main.c", 3, 12))
            .with_hint("add ';' here")
            .with_source("    return x {".to_string())
    }

    #[test]
    fn color_policy_from_arg_ok() {
        assert_eq!(ColorPolicy::from_arg("always").unwrap(), ColorPolicy::Always);
        assert_eq!(ColorPolicy::from_arg("never").unwrap(), ColorPolicy::Never);
        assert_eq!(ColorPolicy::from_arg("auto").unwrap(), ColorPolicy::Auto);
        assert!(ColorPolicy::from_arg("maybe").is_err());
    }

    #[test]
    fn format_style_from_arg_ok() {
        assert_eq!(FormatStyle::from_arg("github").unwrap(), FormatStyle::Github);
        assert_eq!(FormatStyle::from_arg("clang").unwrap(), FormatStyle::Clang);
        assert_eq!(FormatStyle::from_arg("msvc").unwrap(), FormatStyle::Msvc);
        assert_eq!(FormatStyle::from_arg("vi").unwrap(), FormatStyle::Vi);
        assert_eq!(FormatStyle::from_arg("sarif").unwrap(), FormatStyle::Sarif);
        assert!(FormatStyle::from_arg("rust").is_err());
    }

    #[test]
    fn render_github_has_caret_and_arrow() {
        let s = render(&sample(), FormatStyle::Github);
        assert!(s.contains("error[E0001]:"));
        assert!(s.contains("-->"));
        assert!(s.contains("^"));
        assert!(s.contains("hint:"));
    }

    #[test]
    fn render_clang_strips_brackets() {
        let s = render(&sample(), FormatStyle::Clang);
        assert!(s.starts_with("error: "));
        assert!(!s.contains("error[E"));
        assert!(s.contains("^"));
    }

    #[test]
    fn render_msvc_uses_file_line_col() {
        let s = render(&sample(), FormatStyle::Msvc);
        assert!(s.contains("main.c(3,12): error E0001:"));
    }

    #[test]
    fn render_vi_is_single_line() {
        let s = render(&sample(), FormatStyle::Vi);
        let lines: Vec<&str> = s.lines().collect();
        assert_eq!(lines.len(), 1);
        assert!(s.contains("main.c:3:12"));
    }

    #[test]
    fn sarif_emits_valid_json_envelope() {
        let d = sample();
        let s = render_sarif(std::slice::from_ref(&d));
        assert!(s.contains("\"$schema\""));
        assert!(s.contains("\"version\": \"2.1.0\""));
        assert!(s.contains("\"name\": \"dcc\""));
        assert!(s.contains("\"ruleId\": \"E0001\""));
        assert!(s.contains("\"startLine\": 3"));
        assert!(s.contains("\"uri\": \"main.c\""));
    }

    #[test]
    fn sarif_handles_multiple_diags() {
        let mut d1 = sample();
        d1.code = "E0001";
        let mut d2 = sample();
        d2.code = "E0002";
        d2.msg = "another".to_string();
        let s = render_sarif(&[d1, d2]);
        assert!(s.contains("\"E0001\""));
        assert!(s.contains("\"E0002\""));
    }

    #[test]
    fn sarif_escapes_specials() {
        let mut d = sample();
        d.msg = "needs \"quote\" and \\ and \nnewline".to_string();
        let s = render_sarif(std::slice::from_ref(&d));
        assert!(s.contains("\\\"quote\\\""));
        assert!(s.contains("\\\\"));
        assert!(s.contains("\\n"));
    }

    #[test]
    fn template_tree_expands_nested() {
        let mut d = sample();
        d.msg = "cannot match Foo<int, Bar<float, char>>".to_string();
        let tree = build_template_tree(&d.msg);
        assert!(tree.contains("Foo<"));
        assert!(tree.contains("Bar<"));
    }

    #[test]
    fn template_tree_ignores_non_template() {
        let mut d = sample();
        d.msg = "simple error".to_string();
        assert_eq!(template_tree_tail(&d), "");
    }

    #[test]
    fn render_github_matches_display_impl() {
        let d = sample();
        let a = render(&d, FormatStyle::Github);
        let b = format!("{}", d);
        // 仅末尾换行差异允许
        assert_eq!(a.trim_end(), b.trim_end());
    }

    #[test]
    fn d758_consecutive_identical_error_keeps_sentence_and_drops_caret_block() {
        // 尺 = gcc 15.3.0 实测 `int k = 2; int arr[k][k];` ⇒ 两句 `1:16 variably modified ‘arr’ at
        // file scope`（两枚维度各一问）、源码与 caret 段**只贴一份**（`.work_tmp/st_d758/b/c1.sh`）
        let mut a = sample();
        a.sev = Severity::Error;
        let plan = d758_render_plan(&[a.clone(), a.clone()]);
        assert_eq!(plan.len(), 2, "D758: 连着两枚同位置同句的 Error 不许再丢");
        assert!(!plan[0].1, "D758: 头一枚要交整段");
        assert!(plan[1].1, "D758: 连着第二枚只许交头");
        let full = render(&a, FormatStyle::Github);
        let head = d758_head_text(&full, true);
        assert!(full.lines().count() > 2, "D758: 整段本来带源码与 caret（否则这枚断言空转）");
        assert_eq!(head.lines().count(), 2, "D758: 只交头那一档 = 句子 + 位置两行");
        assert!(!head.contains('^'), "D758: 那一档不许重贴 caret");
        assert!(head.contains("error["), "D758: 那一档不许把句子本身也截掉");
        let vi = d758_head_text(&render(&a, FormatStyle::Vi), false);
        assert_eq!(vi.lines().count(), 1, "D758: 单行格式那一档只留一行");
    }

    #[test]
    fn d758_non_adjacent_and_different_sentence_errors_stay_intact() {
        // gcc 的抑制只看「紧挨着的前一枚位置」⇒ 中间隔了别句、或句子不同，都各交一整段
        let mut a = sample();
        a.sev = Severity::Error;
        a.msg = "first sentence".to_string();
        let mut w = sample();
        w.sev = Severity::Warning;
        w.msg = "a warning between".to_string();
        let mut b = sample();
        b.sev = Severity::Error;
        b.msg = "second sentence".to_string();
        let plan = d758_render_plan(&[a.clone(), w.clone(), a.clone()]);
        assert_eq!(plan.len(), 3, "D758: 隔了一枚也要照 gcc 交三句");
        assert!(plan.iter().all(|(_, h)| !h), "D758: 不相邻 ⇒ 一枚都不许只交头");
        let plan2 = d758_render_plan(&[a.clone(), b.clone()]);
        assert_eq!(plan2.len(), 2, "D758: 同位置不同句两枚都要交");
        assert!(plan2.iter().all(|(_, h)| !h), "D758: 句子不同 ⇒ 各交整段");
    }

    #[test]
    fn d758_warning_side_keeps_the_old_dedup_and_the_key_has_one_seat() {
        // Warning/Note 那一侧维持原样（错误风暴上限那一格靠去重，本站一枚都不许动）
        let mut w = sample();
        w.sev = Severity::Warning;
        w.msg = "dup warning".to_string();
        let plan = d758_render_plan(&[w.clone(), w.clone()]);
        assert_eq!(plan.len(), 1, "D758: Warning 的去重一枚都不许多交");
        let code = include_str!("diagnostics.rs")
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or("");
        assert!(!code.is_empty(), "D758: 切片锚点失效 ⇒ 形状本空转");
        for (pat, why) in [
            ("fn d758_key(", "那枚位置键只许一处"),
            ("fn d758_render_plan(", "那一问只许一座"),
            ("fn d758_head_text(", "截断那一格只许一处"),
            ("d.print_head_only_with(cfg);", "只交头那一臂一枚读者"),
            ("fn print_with_kind(", "上色那一格只许一处"),
        ] {
            assert_eq!(code.matches(pat).count(), 1, "D758: {why}");
        }
    }
}
