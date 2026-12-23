// src/macro_tokens.rs —— 词法级（pp-token）宏展开与展开缓存
//
// GCC 的 libcpp 在 **token 流**上做宏展开：参数、替换表、#/## 都是 token 操作，
// 展开结果直接插回输入流重扫，靠 hideset 防自引用，天然收敛到不动点。
// dcc 旧实现是文本级扫描 + 8 轮重扫上限：跨边界调用链超过 8 轮就残留未展开宏
// （nouveau 的 PUSH→PUSH_→PUSH_NV_4→PUSH_4D 就是这么炸的）。
//
// 这里实现 token 流版本的展开器，作为 `preproc.rs` 的**首选路径**：
//   * 展开结果就地插回输入流并从原位置继续扫 ⇒ 没有「轮数」概念；
//   * 每个 token 带 hideset，展开体加上被展开宏名 ⇒ 自引用自动涂蓝，终止可证；
//   * 展开结果按 (输入 token 序列, 宏状态哈希) 缓存，重复行直接命中；
//   * 遇到旧实现的控制字符哨兵 / `__LINE__` 等上下文宏 / 不支持的形状时
//     返回 `None`，调用方回落到既有的文本级路径（不牺牲正确性）。
//
// 本模块只处理词法，不碰语义，也不进产物字节。

use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TkKind {
    Ident,
    Number,
    Str,
    Char,
    Punct,
    White,
    Newline,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MacroTok {
    pub(crate) text: String,
    pub(crate) kind: TkKind,
    /// 蓝漆：名字在 hideset 里的宏不得再被这个 token 展开。
    pub(crate) hide: HashSet<String>,
}

impl MacroTok {
    fn plain(text: String, kind: TkKind) -> Self {
        Self {
            text,
            kind,
            hide: HashSet::new(),
        }
    }

    /// 展开体 token 继承调用点的 hideset 并加上当前宏名。
    fn with_hide(&self, mut hide: HashSet<String>) -> Self {
        hide.extend(self.hide.iter().cloned());
        Self {
            text: self.text.clone(),
            kind: self.kind,
            hide,
        }
    }
}

/// 一个宏定义的 token 视图。由 `preproc::MacroDef` 的 body 现算，
/// 不另立宏表真源。
#[derive(Clone, Debug)]
pub(crate) struct TokenMacro {
    pub(crate) params: Option<Vec<String>>,
    pub(crate) variadic: bool,
    pub(crate) body: Vec<MacroTok>,
}

/// 返回带引号字面量（含起始引号）之后的偏移。转义按字节跳两格。
fn quoted_end(b: &[u8], start: usize) -> Option<usize> {
    let q = *b.get(start)?;
    let mut i = start + 1;
    while i < b.len() {
        if b[i] == b'\\' && i + 1 < b.len() {
            i += 2;
            continue;
        }
        if b[i] == q {
            return Some(i + 1);
        }
        i += 1;
    }
    None
}

/// pp-token 化。失败即回落文本路径：控制字符哨兵（`\x01`/`\x02`/`\x03`）
/// 是旧路径私有的标记，token 层不认识也不该认识。
pub(crate) fn lex(src: &str) -> Result<Vec<MacroTok>, ()> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c < 0x20 && c != b'\n' && c != b'\t' && c != b'\r' {
            return Err(());
        }
        if c == b'\n' {
            out.push(MacroTok::plain("\n".to_string(), TkKind::Newline));
            i += 1;
            continue;
        }
        if c == b' ' || c == b'\t' || c == b'\r' {
            let start = i;
            while i < b.len() && matches!(b[i], b' ' | b'\t' | b'\r') {
                i += 1;
            }
            out.push(MacroTok::plain(
                String::from_utf8_lossy(&b[start..i]).to_string(),
                TkKind::White,
            ));
            continue;
        }
        if c == b'"' || c == b'\'' {
            let Some(end) = quoted_end(b, i) else {
                return Err(());
            };
            out.push(MacroTok::plain(
                String::from_utf8_lossy(&b[i..end]).to_string(),
                if c == b'"' { TkKind::Str } else { TkKind::Char },
            ));
            i = end;
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' || c >= 0x80 {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] >= 0x80) {
                i += 1;
            }
            let word = &b[start..i];
            // `L'X'` / `u8"..."` are ONE pp-token, not an identifier
            // followed by a literal. Splitting them lets a macro named
            // `L` expand inside a wide char literal (gcc torture
            // 970214-1.c / 970214-2.c).
            if matches!(word, b"L" | b"u" | b"U" | b"u8" | b"R")
                && i < b.len()
                && matches!(b[i], b'"' | b'\'')
            {
                if let Some(end) = quoted_end(b, i) {
                    out.push(MacroTok::plain(
                        String::from_utf8_lossy(&b[start..end]).to_string(),
                        if b[i] == b'"' { TkKind::Str } else { TkKind::Char },
                    ));
                    i = end;
                    continue;
                }
            }
            out.push(MacroTok::plain(String::from_utf8_lossy(word).to_string(), TkKind::Ident));
            continue;
        }
        if c.is_ascii_digit() {
            let start = i;
            while i < b.len()
                && (b[i].is_ascii_alphanumeric() || matches!(b[i], b'.' | b'_' | b'\''))
            {
                i += 1;
            }
            out.push(MacroTok::plain(
                String::from_utf8_lossy(&b[start..i]).to_string(),
                TkKind::Number,
            ));
            continue;
        }
        // 多字符标点：## / ... / <<= / >>= / -> / ++ / 复合赋值 …
        let rest = &b[i..];
        let multi = [
            "<<=", ">>=", "...", "##", "->", "++", "--", "<<", ">>", "<=", ">=", "==", "!=", "&&",
            "||", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", ".*", "::",
        ]
        .iter()
        .find(|p| rest.starts_with(p.as_bytes()));
        if let Some(p) = multi {
            out.push(MacroTok::plain((*p).to_string(), TkKind::Punct));
            i += p.len();
        } else {
            out.push(MacroTok::plain((c as char).to_string(), TkKind::Punct));
            i += 1;
        }
    }
    Ok(out)
}

/// 哪些 token 必须留给旧路径：`__LINE__` 一类上下文宏要按物理行号算，
/// `_Pragma` 要写回 `pending_pragmas`，token 层没有这些上下文。
pub(crate) fn needs_legacy_context(t: &MacroTok) -> bool {
    if t.kind != TkKind::Ident {
        return false;
    }
    matches!(
        t.text.as_str(),
        "__LINE__"
            | "__FILE__"
            | "__COUNTER__"
            | "__DATE__"
            | "__TIME__"
            | "__TIMESTAMP__"
            | "__BASE_FILE__"
            | "__INCLUDE_LEVEL__"
            | "__has_include"
            | "__has_extension"
            | "__has_feature"
            | "__has_builtin"
            | "_Pragma"
            | "__VA_OPT__"
            | "__VA_ARGS__"
    )
}

fn is_pasting(t: &MacroTok, s: &str) -> bool {
    t.kind == TkKind::Punct && t.text == s
}

fn skip_trivia(tokens: &[MacroTok], mut i: usize) -> usize {
    while i < tokens.len() && matches!(tokens[i].kind, TkKind::White | TkKind::Newline) {
        i += 1;
    }
    i
}

/// 收集实参：从 `(` 之后到匹配的 `)`，按顶层逗号切分。
fn collect_args(tokens: &[MacroTok], open: usize) -> Result<(Vec<Vec<MacroTok>>, usize), ()> {
    let mut args = vec![Vec::new()];
    let mut depth = 1usize;
    let mut i = open + 1;
    while i < tokens.len() {
        let t = &tokens[i];
        if is_pasting(t, "(") {
            depth += 1;
            args.last_mut().unwrap().push(t.clone());
        } else if is_pasting(t, ")") {
            depth -= 1;
            if depth == 0 {
                // FOO() 表示零个实参；FOO(a,) 保留末尾空实参。
                if args.len() == 1
                    && args[0]
                        .iter()
                        .all(|x| matches!(x.kind, TkKind::White | TkKind::Newline))
                {
                    args.clear();
                }
                return Ok((args, i));
            }
            args.last_mut().unwrap().push(t.clone());
        } else if is_pasting(t, ",") && depth == 1 {
            args.push(Vec::new());
        } else {
            args.last_mut().unwrap().push(t.clone());
        }
        i += 1;
    }
    Err(())
}

fn paste(a: &MacroTok, b: &MacroTok) -> MacroTok {
    let mut text = a.text.clone();
    text.push_str(&b.text);
    match lex(&text) {
        Ok(mut v) if v.len() == 1 => {
            let mut t = v.remove(0);
            t.hide = a.hide.intersection(&b.hide).cloned().collect();
            t
        },
        _ => {
            let mut t = MacroTok::plain(text, TkKind::Ident);
            t.hide = a.hide.intersection(&b.hide).cloned().collect();
            t
        },
    }
}

fn stringify(raw: &[MacroTok]) -> MacroTok {
    // C11 6.10.3.2：去掉首尾空白，每段中间空白折叠成一个空格；
    // token 之间原本没有空白的地方不得凭空插入（否则 `f(x)` 变成 `f ( x )`）。
    let mut inner = String::new();
    let mut pending_space = false;
    let mut seen_token = false;
    for t in raw {
        if matches!(t.kind, TkKind::White | TkKind::Newline) {
            if seen_token {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            inner.push(' ');
            pending_space = false;
        }
        if matches!(t.kind, TkKind::Str | TkKind::Char) {
            // C11 6.10.3.2：字符串化时字面量内部的 `"` 与 `\` 必须再转义一次。
            for ch in t.text.chars() {
                if ch == '"' || ch == '\\' {
                    inner.push('\\');
                }
                inner.push(ch);
            }
        } else {
            inner.push_str(&t.text);
        }
        seen_token = true;
    }
    MacroTok::plain(format!("\"{}\"", inner), TkKind::Str)
}

/// 替换表：先处理 `#`/`##`，再普通参数代回。实参展开用同一套引擎递归完成。
fn substitute(
    body: &[MacroTok],
    params: &Option<Vec<String>>,
    variadic: bool,
    raw_args: &[Vec<MacroTok>],
    expanded_args: &[Vec<MacroTok>],
    _macros: &HashMap<String, TokenMacro>,
) -> Result<Vec<MacroTok>, ()> {
    let param_index = |name: &str| -> Option<usize> {
        let ps = params.as_ref()?;
        ps.iter().position(|p| p == name).or_else(|| {
            if variadic && name == "__VA_ARGS__" {
                ps.iter().position(|p| p == "__VA_ARGS__")
            } else {
                None
            }
        })
    };
    let mut out: Vec<MacroTok> = Vec::new();
    let mut i = 0;
    while i < body.len() {
        let t = &body[i];
        if matches!(t.kind, TkKind::White | TkKind::Newline) {
            out.push(t.clone());
            i += 1;
            continue;
        }
        // # param：用**原始**实参字符串化；token 之间跳过空白。
        if is_pasting(t, "#") {
            let j = skip_trivia(body, i + 1);
            if j < body.len() && body[j].kind == TkKind::Ident {
                if let Some(idx) = param_index(&body[j].text) {
                    let raw = raw_args.get(idx).map(|v| v.as_slice()).unwrap_or(&[]);
                    out.push(stringify(raw));
                    i = j + 1;
                    continue;
                }
            }
        }
        // ##：前一枚 token 与后一枚 token 粘贴；两侧空白不进结果。
        if is_pasting(t, "##") {
            let j = skip_trivia(body, i + 1);
            if j >= body.len() {
                return Err(());
            }
            let r = &body[j];
            let rhs_param = if r.kind == TkKind::Ident {
                param_index(&r.text)
            } else {
                None
            };
            let rhs: Vec<MacroTok> = if let Some(idx) = rhs_param {
                raw_args.get(idx).cloned().unwrap_or_default()
            } else {
                vec![r.clone()]
            };
            while out
                .last()
                .is_some_and(|x| matches!(x.kind, TkKind::White | TkKind::Newline))
            {
                out.pop();
            }
            // GNU `,##A`：A 非空时逗号保留、实参保持**分离**（不得粘成
            // 一枚 `,X` token，否则调用点的实参切分会把多个参数当成一个）。
            let comma_elision = variadic
                && rhs_param == params.as_ref().and_then(|p| p.len().checked_sub(1))
                && out.last().is_some_and(|x| is_pasting(x, ","))
                && !rhs.is_empty();
            if comma_elision {
                out.extend(rhs.iter().cloned());
                i = j + 1;
                continue;
            }
            let Some(mut lhs) = out.pop() else {
                return Err(());
            };
            for r in rhs
                .iter()
                .filter(|x| !matches!(x.kind, TkKind::White | TkKind::Newline))
            {
                lhs = paste(&lhs, r);
            }
            out.push(lhs);
            i = j + 1;
            continue;
        }
        if t.kind == TkKind::Ident {
            if let Some(idx) = param_index(&t.text) {
                let mut arg = expanded_args.get(idx).cloned().unwrap_or_default();
                while arg
                    .first()
                    .is_some_and(|x| matches!(x.kind, TkKind::White | TkKind::Newline))
                {
                    arg.remove(0);
                }
                while arg
                    .last()
                    .is_some_and(|x| matches!(x.kind, TkKind::White | TkKind::Newline))
                {
                    arg.pop();
                }
                out.extend(arg);
                i += 1;
                continue;
            }
        }
        out.push(t.clone());
        i += 1;
    }
    Ok(out)
}

/// 展开后的 token 流上限。只防病态输入：正常宏展开的输出不会比输入大两个
/// 数量级（一个 token 至少占 1 字节源文本）。超限返回 `Err`，调用方回落到
/// 文本路径，二者语义等价，只是实现不同。
const MAX_STREAM_TOKENS: usize = 131_072;

/// 核心展开：结果与替换表就地插回流中，从原位置继续扫。没有轮数上限。
pub(crate) fn expand(
    input: Vec<MacroTok>,
    macros: &HashMap<String, TokenMacro>,
    max_expansions: usize,
) -> Result<Vec<MacroTok>, ()> {
    let mut stream = input;
    let mut i = 0usize;
    // 只防病态输入：hide set 正常会把递归截断，这个预算永远不该在真实代码里触发。
    let mut budget = max_expansions;
    while i < stream.len() {
        let tok = stream[i].clone();
        if tok.kind != TkKind::Ident {
            i += 1;
            continue;
        }
        let name = tok.text.clone();
        let Some(def) = macros.get(&name) else {
            i += 1;
            continue;
        };
        if tok.hide.contains(&name) {
            i += 1;
            continue;
        }
        budget = budget.checked_sub(1).ok_or(())?;
        let mut hide = tok.hide.clone();
        hide.insert(name.clone());

        let replacement = match &def.params {
            None => {
                let body = substitute(&def.body, &None, def.variadic, &[], &[], macros)?;
                body.into_iter()
                    .map(|t| t.with_hide(hide.clone()))
                    .collect::<Vec<_>>()
            },
            Some(params) => {
                let open = skip_trivia(&stream, i + 1);
                if open >= stream.len() || !is_pasting(&stream[open], "(") {
                    // 不是调用：函数式宏名原样保留。
                    i += 1;
                    continue;
                }
                let (mut raw_args, close) = collect_args(&stream, open)?;
                let mut expanded_args = Vec::with_capacity(raw_args.len());
                for a in &raw_args {
                    expanded_args.push(expand(a.clone(), macros, max_expansions)?);
                }
                // 可变参数：C23 `...` 与 GNU `name...` 的额外实参都并入
                // **最后一个形参本身**（不是它前面那个），保持实参顺序。
                if def.variadic && !params.is_empty() {
                    let va = params.len() - 1;
                    while raw_args.len() < va + 1 {
                        raw_args.push(Vec::new());
                        expanded_args.push(Vec::new());
                    }
                    if raw_args.len() > va + 1 {
                        let comma = || MacroTok::plain(",".to_string(), TkKind::Punct);
                        let mut merged = raw_args[va].clone();
                        for extra in raw_args.iter().skip(va + 1) {
                            merged.push(comma());
                            merged.extend(extra.iter().cloned());
                        }
                        let mut merged_exp = expanded_args[va].clone();
                        for extra in expanded_args.iter().skip(va + 1) {
                            merged_exp.push(comma());
                            merged_exp.extend(extra.iter().cloned());
                        }
                        raw_args.truncate(va + 1);
                        raw_args[va] = merged;
                        expanded_args.truncate(va + 1);
                        expanded_args[va] = merged_exp;
                    }
                }
                if raw_args.len() != params.len()
                    && !(def.variadic && raw_args.len() >= params.len().saturating_sub(1))
                {
                    return Err(());
                }
                let body = substitute(
                    &def.body,
                    &Some(params.clone()),
                    def.variadic,
                    &raw_args,
                    &expanded_args,
                    macros,
                )?;
                let n = close - i + 1;
                stream.drain(i..i + n);
                let rep: Vec<MacroTok> = body
                    .into_iter()
                    .map(|t| t.with_hide(hide.clone()))
                    .collect();
                stream.splice(i..i, rep.iter().cloned());
                if stream.len() > MAX_STREAM_TOKENS {
                    return Err(());
                }
                continue;
            },
        };
        stream.splice(i..i + 1, replacement);
        if stream.len() > MAX_STREAM_TOKENS {
            return Err(());
        }
        // 不前进 i：新插进来的 token 立即接受重扫（跨边界调用在这里自然接上）。
    }
    Ok(stream)
}

/// 把 token 流渲染回源码文本。只在相邻两个「词」token 之间补空格，
/// 保证 `A B`、`1 2` 不会被粘成新 token；其余形状原样拼接。
pub(crate) fn render(tokens: &[MacroTok]) -> String {
    let mut out = String::new();
    let mut prev: Option<TkKind> = None;
    for t in tokens {
        let word = matches!(t.kind, TkKind::Ident | TkKind::Number);
        if word && prev.is_some_and(|p| matches!(p, TkKind::Ident | TkKind::Number)) {
            out.push(' ');
        }
        out.push_str(&t.text);
        prev = Some(t.kind);
    }
    out
}

/// 展开缓存：键为输入 token 序列 + 宏状态哈希。宏表每发生一次
/// `#define`/`#undef` 就 bump generation 清表，避免陈旧命中。
#[derive(Default)]
pub(crate) struct ExpansionCache {
    generation: u64,
    entries: HashMap<u64, Vec<MacroTok>>,
}

impl ExpansionCache {
    pub(crate) fn bump_generation(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.entries.clear();
    }

    pub(crate) fn get(&self, key: u64) -> Option<&Vec<MacroTok>> {
        self.entries.get(&key)
    }

    pub(crate) fn insert(&mut self, key: u64, value: Vec<MacroTok>) {
        // 简单上界：避免预处理超大 TU 时缓存无界增长。
        if self.entries.len() > 4096 {
            self.entries.clear();
        }
        self.entries.insert(key, value);
    }

    pub(crate) fn key(&self, tokens: &[MacroTok], macro_hash: u64) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64 ^ self.generation;
        for t in tokens {
            for b in t.text.as_bytes() {
                h ^= *b as u64;
                h = h.wrapping_mul(0x0100_0000_01b3);
            }
            h ^= t.kind as u64 as u8 as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h ^= macro_hash;
        h.wrapping_mul(0x0100_0000_01b3)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn macro_(params: Option<&[&str]>, body: &str) -> TokenMacro {
        TokenMacro {
            params: params.map(|p| p.iter().map(|s| s.to_string()).collect()),
            variadic: false,
            body: lex(body).unwrap(),
        }
    }

    fn run(src: &str, defs: &[(&str, TokenMacro)]) -> String {
        let macros: HashMap<String, TokenMacro> = defs
            .iter()
            .map(|(n, m)| ((*n).to_string(), m.clone()))
            .collect();
        let tokens = lex(src).unwrap();
        render(&expand(tokens, &macros, 100_000).unwrap())
    }

    #[test]
    fn object_chain_beyond_eight_rounds() {
        // 12 层转发链：旧实现 8 轮上限会残留 A12。
        let mut map: HashMap<String, TokenMacro> = HashMap::new();
        for i in 0..12 {
            map.insert(format!("A{}", i), macro_(None, &format!("A{}", i + 1)));
        }
        map.insert("A12".to_string(), macro_(None, "done"));
        let out = render(&expand(lex("A0").unwrap(), &map, 100_000).unwrap());
        assert_eq!(out.trim(), "done");
    }

    #[test]
    fn cross_boundary_function_call_joins_in_one_pass() {
        let mut map = HashMap::new();
        map.insert("F_".to_string(), macro_(Some(&["x"]), "x + 1"));
        map.insert("F".to_string(), macro_(None, "F_"));
        let out = render(&expand(lex("F(41)").unwrap(), &map, 100_000).unwrap());
        assert_eq!(out.trim(), "41 + 1");
    }

    #[test]
    fn hideset_stops_self_reference() {
        let mut map = HashMap::new();
        map.insert("X".to_string(), macro_(None, "X"));
        let out = render(&expand(lex("X").unwrap(), &map, 100_000).unwrap());
        assert_eq!(out.trim(), "X");
    }

    #[test]
    fn paste_and_stringify_are_token_level() {
        let mut map = HashMap::new();
        map.insert("CAT".to_string(), macro_(Some(&["a", "b"]), "a ## b"));
        map.insert("STR".to_string(), macro_(Some(&["a"]), "# a"));
        map.insert("AB".to_string(), macro_(None, "ok"));
        let out = render(&expand(lex("CAT(A,B) STR(hi there)").unwrap(), &map, 100_000).unwrap());
        assert!(out.contains("ok"), "{out}");
        assert!(out.contains("\"hi there\""), "{out}");
    }

    #[test]
    fn cache_is_keyed_by_macro_state() {
        let mut cache = ExpansionCache::default();
        let t = lex("X").unwrap();
        let k = cache.key(&t, 1);
        cache.insert(k, t.clone());
        assert!(cache.get(k).is_some());
        cache.bump_generation();
        let k2 = cache.key(&t, 1);
        assert!(cache.get(k2).is_none());
    }

    #[test]
    fn legacy_context_bails_out() {
        let t = lex("__LINE__").unwrap();
        assert!(needs_legacy_context(&t[0]));
    }
}
