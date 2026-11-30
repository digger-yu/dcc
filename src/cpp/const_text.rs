//! 文本形式整数常量表达式求值 ( dcc++ native 语义层的"字面量单一真源")
//!
//! ## 为什么需要这个模块
//!
//! parser 对 `enum X { A = 1, B = A + 2 };` 这类声明只保留 **初始化器源码
//! 文本** (`CppDecl::Enum::variants: Vec<(String, Option<String>)>`), 拿不到
//! 结构化的 `CppExpr`。历史上字面量 parse 至少散落三处
//! (`parser::parse_int_text`、`template::parse_int_text`、`sema` 里两处内联
//! 复制), 且全都只认纯字面量 (十进制/十六进制), 于是:
//!
//! * `B = A + 2` 求值失败 → 枚举常量值被静默丢弃;
//! * `1 << 3` / `'A'` / `~0` 等常见写法同样丢失。
//!
//! 本模块集中提供唯一一份"文本 → i128 常量"的求值实现: 先 tokenize, 再按
//! C++ 运算符优先级做递归下降。任何需要折叠整数常量文本的语义层调用点都应
//! 走这里, 不要再复制 parse。
//!
//! [`crate::cpp::sema`] 用它在登记枚举常量时记录真实值。

use std::collections::HashMap;

/// 解析单个整数字面量文本。
///
/// 支持十进制、`0x` 十六进制、`0b` 二进制、`0` 八进制, C++14 的 `'`
/// 数字分隔符, 以及 u/U/l/L 整数后缀。失败返回 `None`。
pub fn parse_integer_literal_text(text: &str) -> Option<i128> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    // 允许**前导**一元 `+`/`-`：调用点（枚举量初值、case 标签、模板非类型实参）传的是
    // 已经拼好的单个 token 文本, 里面可能出现 `-1`。`-` 出现在别处（如 `1-2`）会被下面
    // 的字符白名单拒掉, 所以这里不会把任意表达式文本误当成字面量。
    let (sign, t) = match t.strip_prefix('-') {
        Some(r) => (-1i128, r.trim()),
        None => (1i128, t.strip_prefix('+').unwrap_or(t).trim()),
    };
    if t.is_empty() {
        return None;
    }
    // 只允许 数字 / a-f A-F / x X / '_' / 整数后缀 字符, 其它一律不是字面量
    if !t
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '\'')
    {
        return None;
    }
    // 后缀语法只有一份真源: `crate::tokens::strip_int_suffix` (u/U/l/L 任意组合
    // + C23 `wb`/`uwb` + C99 虚数 i/I/j/J)。
    //
    // 但本函数**不接受虚数后缀**: 调用点是枚举量初值 / case 标签 / 非类型模板实参,
    // `3i` 在那里不是整数常量。真源会把 `i` 剥掉, 于是照抄它会静默得到 3 —— 与本文件
    // 「解不出就 None, 绝不静默给值」的口径相反, 所以在委托之前先把这一形拒掉。
    let imaginary = t.ends_with(|c: char| "iIjJ".contains(c));
    let digits = crate::tokens::strip_int_suffix(t);
    if imaginary || digits.is_empty() {
        return None;
    }
    let cleaned: String = digits.chars().filter(|&c| c != '\'').collect();
    if cleaned.is_empty() {
        return None;
    }
    let (radix, rest) = if let Some(h) = cleaned
        .strip_prefix("0x")
        .or_else(|| cleaned.strip_prefix("0X"))
    {
        (16, h.to_string())
    } else if let Some(b) = cleaned
        .strip_prefix("0b")
        .or_else(|| cleaned.strip_prefix("0B"))
    {
        (2, b.to_string())
    } else if let Some(o) = cleaned
        .strip_prefix("0o")
        .or_else(|| cleaned.strip_prefix("0O"))
    {
        // C++23 / C23 的显式八进制前缀 `0o17`。必须在前导 0 分支**之前**判,
        // 否则 `0o17` 会被当成八进制前导 0 + 数码 `o17` 而折不出值。
        (8, o.to_string())
    } else if cleaned.len() > 1 && cleaned.starts_with('0') {
        (8, cleaned[1..].to_string())
    } else {
        (10, cleaned.clone())
    };
    if rest.is_empty() {
        return None;
    }
    if !rest.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    i128::from_str_radix(&rest, radix).ok().map(|v| sign * v)
}

/// 数字字面量文本是否**浮点** —— 整/浮分类的**唯一**入口。
///
/// 规则（[lex.icon] / [lex.fcon]）：十六进制必须单独判, 因为 `e`/`E` 在十六进制里是
/// **数字**而不是指数记号, 只有 `p`/`P` 指数（或小数点）才构成十六进制浮点；十进制一侧
/// `e`/`E` 是指数记号。剥后缀时十六进制一侧只认 `u`/`l`：`f`/`F` 是十六进制数字, 剥掉
/// 就把 `0xFF` 变成了 `0x`。
///
/// 这个判据历史上在 `src/cpp/parser.rs` 里有**两处独立实现**（分类入口
/// `is_float_number` 与词法截断回接的前谓词）, 两处都只看 `contains('e')`, 于是
/// `0x004e` / `0x1e8` / `0xdeadbeef` 被误判成浮点、`0x1e + 3` 被粘成单个 token；误分类
/// 的文本再落到只认十进制的 parse 上, 经 `unwrap_or(0)` **伪装成一次成功编译**（实测
/// 值 0 而 g++ 是 78 / 488）。**新增数字语法时只扩本函数**, 不要在调用点复制判据。
pub fn is_floating_literal_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.starts_with("0x") {
        let body = lower.trim_end_matches(['u', 'l']);
        return body.contains('.') || body.contains('p');
    }
    let t = text.trim_end_matches(['u', 'U', 'l', 'L', 'f', 'F']);
    t.contains('.') || t.contains('e') || t.contains('E')
}

/// 词法层把一个数字文本**截断**在指数记号上（`1.0e` + `-` + `05f` ← `1.0e-05f`）时,
/// 语法层是否应把后续 token 回接回去。
///
/// 谓词必须**基数无关**：十六进制里 `e` 是数字, `0x1e` 已经是一个完整的整数 token,
/// 回接会把 `0x1e + 3` 粘成单个数字文本, 再经整数字面量 parse 变成**静默的 0**（实测
/// g++ 是 33）。与 [`is_floating_literal_text`] 同源, 故一并放在真源里。
///
/// 另外要求文本**以数码或 `.` 开头且不只有一个字符**：[lex.fcon] 允许省略整数部分
/// （`.5e-1` 的词法截断文本就是 `.5e`）, 所以首位可以是小数点; 单纯的 `e` 是标识符
/// 而不是被截断的数（少了这一条会让谓词对单字符假阳）。
pub fn is_truncated_exponent_text(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() >= 2
        && (b[0].is_ascii_digit() || b[0] == b'.')
        && !matches!(b.get(0..2), Some(b"0x") | Some(b"0X"))
        && matches!(b.last(), Some(b'e') | Some(b'E'))
}

/// 字符字面量文本（`'a'` / `'\n'` / `'\x41'`）的值；不是字符字面量时 `None`。
///
/// 与 [`parse_integer_literal_text`] 并列的整型常量文本入口：[lex.con] 里字符字面量是
/// 整型常量表达式, 枚举量初值 / case 标签都可能写成 `'0'`。历史上 `parser.rs` 里另有一份
/// 只认 6 种转义的实现（`'\0'`/`'\\'`/`'\''` 之外一律失败 → 枚举量值被静默丢弃）,
/// 现统一走这里。
pub fn char_literal_value(text: &str) -> Option<i128> {
    let (val, consumed) = parse_char_literal(text.trim())?;
    // 只接受整段文本就是一个字符字面量（后面还有内容说明是表达式, 交给上层）
    if consumed != text.trim().len() {
        return None;
    }
    Some(val)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ConstTok<'a> {
    Num(i128),
    Ident(&'a str),
    Punct(&'a str),
}

const LONG_PUNCT: &[&str] = &["<<", ">>", "<=", ">=", "==", "!=", "&&", "||"];
const SHORT_PUNCT: &[&str] = &[
    "+", "-", "*", "/", "%", "&", "|", "^", "~", "!", "(", ")", "<", ">", "?", ":", ",",
];

/// tokenize 常量表达式文本; 遇到无法识别的字符 (如 `.` / `::`) 返回 `None`。
fn tokenize_const_text(text: &str) -> Option<Vec<ConstTok<'_>>> {
    let mut out: Vec<ConstTok> = Vec::new();
    let mut rest = text;
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        let b = rest.as_bytes();
        let c = b[0] as char;
        if c == '\'' {
            // 字符字面量: 'A' / '\n' / '\\' / '\0'
            let (val, consumed) = parse_char_literal(rest)?;
            out.push(ConstTok::Num(val));
            rest = &rest[consumed..];
            continue;
        }
        if c.is_ascii_digit() {
            let end = rest
                .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '\''))
                .unwrap_or(rest.len());
            let lit = &rest[..end];
            out.push(ConstTok::Num(parse_integer_literal_text(lit)?));
            rest = &rest[end..];
            continue;
        }
        if c.is_alphabetic() || c == '_' {
            let end = rest
                .find(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
                .unwrap_or(rest.len());
            out.push(ConstTok::Ident(&rest[..end]));
            rest = &rest[end..];
            continue;
        }
        if let Some(lp) = LONG_PUNCT.iter().find(|p| rest.starts_with(**p)) {
            out.push(ConstTok::Punct(lp));
            rest = &rest[lp.len()..];
            continue;
        }
        if let Some(sp) = SHORT_PUNCT.iter().find(|p| rest.starts_with(**p)) {
            out.push(ConstTok::Punct(sp));
            rest = &rest[sp.len()..];
            continue;
        }
        return None;
    }
    Some(out)
}

/// 解析以 `'` 开头的字符字面量, 返回 (值, 消耗的字节数)。
///
/// 正文逐字节走与窄字符串同一条真源路径 [`decode_string_escapes`], 再按 [lex.con]
/// 把字节大端折叠, 所以以下形态与 C 前端 / g++ 一致:
///
/// * `'\101'` / `'\x41'` 与 `'A'` 同值 (旧路径在此多一道只认 5 种转义的关卡);
/// * 未知转义 `'\B'` → `'B'` (转义表不认时丢反斜杠保留字符, 实测 g++ 是 66);
/// * 多字符常量 `'\101\102'` → 0x4142 (实测 g++ 是 16706)。
fn parse_char_literal(text: &str) -> Option<(i128, usize)> {
    let bytes = text.as_bytes();
    if bytes.first() != Some(&b'\'') {
        return None;
    }
    // 扫到收尾引号: 转义序列 (如 `'\''`) 里的引号跟着反斜杠一起跳过
    let mut end = 1;
    while end < bytes.len() && bytes[end] != b'\'' {
        end += if bytes[end] == b'\\' && end + 1 < bytes.len() {
            2
        } else {
            1
        };
    }
    if end >= bytes.len() {
        return None; // 未闭合: 不是字符字面量, 交给上层诊断
    }
    let body = std::str::from_utf8(&bytes[1..end]).ok()?;
    if body.is_empty() {
        return None; // `''` 不是合法字符字面量, 不能静默当 0
    }
    let mut val: i128 = 0;
    for &b in &decode_string_escapes(body) {
        val = (val << 8) | i128::from(b);
    }
    Some((val, end + 1))
}

/// 简单转义序列 (`\n` / `\t` / ...) 的**唯一真源**表。八进制与十六进制
/// 数字转义、通用字符名由 [`decode_escape`] 的专用分支处理。
fn simple_escape(c: u8) -> Option<u8> {
    Some(match c {
        b'n' => b'\n',
        b't' => b'\t',
        b'r' => b'\r',
        b'a' => 7,
        b'b' => 8,
        b'f' => 12,
        b'v' => 11,
        b'\\' => b'\\',
        b'\'' => b'\'',
        b'"' => b'"',
        b'?' => b'?',
        b'e' => 27,
        _ => return None,
    })
}

/// 一个转义序列的解码结果 —— 见 [`decode_escape`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodedEscape {
    /// 转义表示的码点。八进制 / 十六进制转义给**未截断**的原值（如
    /// `\x141414141` → `0x141414141`），由调用方按目标宽度截断：窄字符字面量截到
    /// u8（实测 g++ `'\x141414141'` == 65），宽字符截到 wchar_t。
    pub value: u32,
    /// 消耗的字节数（**含**开头的反斜杠）。
    pub used: usize,
    /// 是否为通用字符名（`\u` / `\U`）。窄字面量里 UCN 必须按执行字符集（UTF-8）
    /// 编码成多个字节，而 `\x` / 八进制转义必须原样输出**单个**字节 —— 两类不能混。
    pub ucn: bool,
}

/// 解码 `bytes[at] == b'\\'` 处的一个转义序列。不识别的转义返回 `None`，
/// 由调用方按 GCC 的做法**丢掉反斜杠保留后一个字符**（`\z` → `z`）。
///
/// 这是全仓**唯一**一份转义表（[lex.escape] / [lex.universal-char-names]）。
/// 转义语法此前有 **9 份手写复制**（`src/parser.rs` 的 `parse_str` / `parse_chr` /
/// `parse_wide_str` / `parse_char16_str` / `parse_char32_str`、`src/preproc.rs` 的
/// `unescape_string` / `parse_char_const`、`src/pratt.rs` 的 `parse_char_lit_simple`、
/// 以及本模块旧版），每份漏的规则不同，实测缺陷（g++ 交叉验证）：
///
/// * 宽字符串缺 `\a \b \f \v` → `L"\a"` 得 97（'a'）而 g++ 是 7；
/// * `u"\U.."` / `U"\NNN"` 整个分支缺失 → `U"\101"` 得 49（'1'）而 g++ 是 65；
/// * `\u` 只认 `\u{...}` 花括号形态 → 标准形态 `L"\u00e9"` 得 0 而 g++ 是 233；
/// * 窄串保留未知转义的反斜杠 → `"\z"` 得 2 字节而 g++ 是 1 字节 `'z'`；
/// * `\x` 被硬性截到 2 位 → `"\x141"` 的余下数字被当成正文；
/// * `#if` 的字符常量里 `b'0'` 分支抢在八进制分支之前 → `'\0101'` 静默得 0。
///
/// **新增转义语法只改本函数。**
pub fn decode_escape(bytes: &[u8], at: usize) -> Option<DecodedEscape> {
    if bytes.get(at) != Some(&b'\\') {
        return None;
    }
    let c = *bytes.get(at + 1)?;
    if (b'0'..=b'7').contains(&c) {
        // 八进制: 最多 3 位
        let mut val: u32 = 0;
        let mut n = 0usize;
        while n < 3 {
            match bytes.get(at + 1 + n) {
                Some(d @ b'0'..=b'7') => {
                    val = val * 8 + u32::from(d - b'0');
                    n += 1;
                },
                _ => break,
            }
        }
        return Some(DecodedEscape {
            value: val,
            used: n + 1,
            ucn: false,
        });
    }
    if c == b'x' {
        // 十六进制: 吸收全部连续十六进制位（截断交给调用方, 同 GCC）
        let (val, n) = hex_digits(bytes, at + 2, usize::MAX)?;
        return Some(DecodedEscape {
            value: val,
            used: n + 2,
            ucn: false,
        });
    }
    if c == b'u' || c == b'U' {
        // 通用字符名: `\u` 恰好 4 位 / `\U` 恰好 8 位; GCC 另接受 `\u{...}` 1-6 位扩展
        let want = if c == b'u' { 4 } else { 8 };
        if bytes.get(at + 2) == Some(&b'{') {
            let (val, n) = hex_digits(bytes, at + 3, 6)?;
            if bytes.get(at + 3 + n) == Some(&b'}') {
                return Some(DecodedEscape {
                    value: val,
                    used: n + 4,
                    ucn: true,
                });
            }
            return None;
        }
        let (val, n) = hex_digits(bytes, at + 2, want)?;
        if n != want {
            return None;
        }
        return Some(DecodedEscape {
            value: val,
            used: n + 2,
            ucn: true,
        });
    }
    let v = simple_escape(c)?;
    Some(DecodedEscape {
        value: u32::from(v),
        used: 2,
        ucn: false,
    })
}

/// 从 `from` 起读最多 `max` 个十六进制位, 返回 (值, 读出的位数)。位数不足 `max`
/// 时按实际位数返回（调用方自行判定是否够）；一个都没有时返回 `None`。
fn hex_digits(bytes: &[u8], from: usize, max: usize) -> Option<(u32, usize)> {
    let mut val: u32 = 0;
    let mut n = 0usize;
    while n < max {
        match bytes
            .get(from + n)
            .and_then(|d| char::from(*d).to_digit(16))
        {
            Some(v) => {
                val = val.wrapping_mul(16).wrapping_add(v);
                n += 1;
            },
            None => break,
        }
    }
    if n == 0 {
        return None;
    }
    Some((val, n))
}

/// 十六进制浮点文本 ([lex.fcon]) 的 f64 值：`0x1p3` / `0x1.8p2` / `0x1p-2`。
///
/// Rust 的 `parse::<f64>()` 不认 C99/C++ 的十六进制浮点, 所以这一份解码是全仓**唯一**
/// 实现。以前它躲在 C 前端 (`src/parser.rs::parse_hex_float`), 而 C++ 侧的
/// `native.rs::parse_float_initializer` 见 `0x` 前缀一律不发初值 —— 同一个字面量在
/// **局部语境算得对、在全局初值被拒**, 两份能力不一致。二进制指数畸形 (`0x1p`) 返回
/// `None`（旧实现把它的值当 0 静默）。极大指数仍按 IEEE 语义得 `inf`。
pub fn hex_float_to_f64(text: &str) -> Option<f64> {
    let s = text.trim();
    let s = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    // 类型后缀 (f/F/l/L) 与 GNU 虚数后缀 (i/I/j/J) 都在数值之外
    let s = s.trim_end_matches(['f', 'F', 'l', 'L', 'i', 'I', 'j', 'J']);
    let (mantissa_str, exp_str) = match s.find(['p', 'P']) {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    };
    let (int_part, frac_part) = match mantissa_str.find('.') {
        Some(i) => (&mantissa_str[..i], &mantissa_str[i + 1..]),
        None => (mantissa_str, ""),
    };
    let hex_digit = |c: char| -> Option<f64> {
        match c {
            '0'..='9' => Some(f64::from(c as u32 - u32::from(b'0'))),
            'a'..='f' => Some(f64::from(c as u32 - u32::from(b'a')) + 10.0),
            'A'..='F' => Some(f64::from(c as u32 - u32::from(b'A')) + 10.0),
            _ => None,
        }
    };
    let mut mantissa: f64 = 0.0;
    for c in int_part.chars() {
        if matches!(c, '_' | '\'') {
            continue; // 数字分隔符
        }
        mantissa = mantissa * 16.0 + hex_digit(c)?;
    }
    let mut scale = 1.0 / 16.0;
    for c in frac_part.chars() {
        if matches!(c, '_' | '\'') {
            continue;
        }
        mantissa += hex_digit(c)? * scale;
        scale /= 16.0;
    }
    let binary_exp: i32 = match exp_str {
        Some(e) => e.parse().ok()?,
        None => 0,
    };
    Some(mantissa * 2.0f64.powi(binary_exp))
}

/// 浮点字面量文本 → `f64` 值的**唯一**入口（[lex.fcon]）。
///
/// 与 [`is_floating_literal_text`] 一样，「十六进制浮点必须特殊处理」这件事历史上在
/// 各调用点各写一份：C 前端 `parse_hex_float`、`native.rs::parse_float_initializer`、
/// `lower_ir.rs` 的 `LongDouble` 分支都自己判 `0x` 前缀，而 `pratt.rs::nud_float` 与
/// C 前端的 **`float` 一档根本没接十六进制分支** —— 实测 `float f = 0x1p3f;` 经
/// `"0x1p3f".parse::<f32>()` 失败后 `unwrap_or(0.0)` **静默得 0**（g++ 是 8.0）。
/// 本函数把「剥后缀 → 分基数 → 解码」收成一份，返回 `Option` 以便调用点**用掉**失败
/// （D61: 解析失败必须可见，不得退化成静默 0）。
///
/// `long double` 需要 80 位正确舍入的调用点不要用本函数（经 `f64` 中转会丢尾数，
/// 见 [`crate::float80`]），它们应拿原始文本走 `float80::from_decimal`。
pub fn float_literal_value(text: &str) -> Option<f64> {
    let t = text.trim();
    if t.starts_with("0x") || t.starts_with("0X") {
        return hex_float_to_f64(t);
    }
    // C++14 [lex.fcon] 的 `'` 数字分隔符对浮点同样合法, 而 Rust 的 `parse` 不认它
    // (`float80::from_decimal` 早已自行剥除, 本函数与其保持一致)。
    let digits = split_float_lit_suffix(t).0.replace('\'', "");
    digits.parse::<f64>().ok()
}

/// [`float_literal_value`] 的 `float` 一档：十进制直接按 `f32` 舍入（避开 f64→f32
/// 二次舍入改变最后一位），十六进制经 f64 中转（旧行为是直接 0，这里只会更接近 g++）。
pub fn float_literal_value_f32(text: &str) -> Option<f32> {
    let t = text.trim();
    if t.starts_with("0x") || t.starts_with("0X") {
        return hex_float_to_f64(t).map(|v| v as f32);
    }
    let digits = split_float_lit_suffix(t).0.replace('\'', "");
    digits.parse::<f32>().ok()
}

/// 引号内转义序列文本 (`n` / `\x41` / `\101` / …) 的值 —— 与 [`parse_char_literal`]
/// 共用同一份 [`decode_string_escapes`]，供**已经剥掉引号**的调用点使用。
///
/// 转义表历史上在 C++ 侧另有一份手写实现（`parser.rs::char_lit_value`，11 个 `match`
/// 分支）：它不支持八进制 `\101`（落到 `_ => 0` 而**静默得 0**，g++ 是 65），`\x` 的
/// 数字也只用 `from_str_radix(..).unwrap_or(0)`。任何转义语法只该扩 [`decode_escape`]。
pub fn char_escape_body_value(body: &str) -> i64 {
    // 与字符字面量同一条路径: 先取执行字符集字节再大端折叠, 所以未知转义 (`\B` → 66)
    // 与多字符正文 (`\101\102` → 0x4142) 也不会再静默得 0。
    let mut val: i64 = 0;
    for &b in &decode_string_escapes(body) {
        val = (val << 8) | i64::from(b);
    }
    val
}

/// 整数常量的类型秩 (位数): 能表示该值的**最小**有符号整数秩。
///
/// 这就是 [lex.icon] 对无后缀十进制字面量的量级规则 (int → long → long long
/// 里首个能表示者), 抽成单一真源是因为同一件事有两处需要它:
///
/// * `src/cpp/sema.rs` 给整数字面量推 HIR 类型 (以前硬写 `Integer{bits:32}`);
/// * `src/ssa/expr_rebuild.rs` 的 SSA→AST 重建 —— `Operand::Int(i128)` 本身无类型, 常量节点
///   `ty` 决定立即数物化宽度与 `usual_arith_type` 的推导结果。
///
/// 局限 (已记录): 本函数只看量级。字面量的**后缀** (`1L << 40` 这类小量级 +
/// 宽后缀) 与基数 (十六进制 > INT_MAX 在标准里是 `unsigned int`) 在
/// `CppExpr::IntLit(i64)` 里已被 parser 剥掉, 需要 AST 形状改动才能补齐。
pub fn int_literal_rank_bits(v: i128) -> u16 {
    if v >= i32::MIN as i128 && v <= i32::MAX as i128 {
        32
    } else {
        64
    }
}

/// 整数字面量文本的 [lex.icon] 类型: `(位数, 是否有符号, 是否 long long 档)`。
///
/// 类型由**后缀与数值量级共同**决定: 标准给每个后缀一类候选类型, 取第一个
/// 能表示该值的。十进制无后缀的候选只有有符号类型 (int → long → long long),
/// 而十六进制/八进制/二进制还穿插 unsigned —— 这正是 `0xFFFFFFFF`
/// (`unsigned int`, 乘法在 32 位绕回) 与 `4294967295` (`long`, 不绕回) 的差别。
/// `1L << 40` 同理: 量级规则只会看到 `1` → `int`, 只有后缀能把秩抬到 64 位。
///
/// 第三项区分 `long`/`long long` (本仓两者都是 64 位, 但 Itanium mangling 与
/// 模板非类型实参的符号名不同: `Tpl<42LL>` 里的字面量类型参与 mangle)。
///
/// 无法解析的文本返回 `None` (调用方保持原有 `int` 处理, 不猜类型)。
pub fn int_literal_type(text: &str) -> Option<(u16, bool, bool)> {
    let (bits, signed) = int_literal_candidate_rank(text)?;
    // `long long` 档只可能由后缀强制 (`ll`/`ull`); 无后缀时标准先选 `long`。
    let ll = split_int_lit_suffix(text.trim())
        .1
        .to_ascii_lowercase()
        .matches('l')
        .count()
        >= 2;
    Some((bits, signed, ll))
}

/// [`int_literal_type`] 的前半段: 候选表 + 量级筛选, 返回 `(位数, 符号性)`。
/// 单独的秩查询 (不关心 long long 档) 走这里。
fn int_literal_candidate_rank(text: &str) -> Option<(u16, bool)> {
    let v = parse_integer_literal_text(text)?;
    let t = text.trim();
    // 后缀 = 尾部连续的 u/U/l/L 字符; 剩下的数码部分用于判进位制
    let (_, suffix_raw) = split_int_lit_suffix(t);
    let suffix = suffix_raw.to_ascii_lowercase();
    let has_u = suffix.contains('u');
    let l_rank = suffix.matches('l').count().min(2);
    let plain_dec = is_decimal_literal_text(t);

    // 候选秩: (位数, 符号性), 按 [lex.icon]p5 的表顺序
    let cands: &[(u16, bool)] = if has_u {
        if l_rank == 0 {
            &[(32, false), (64, false)]
        } else {
            &[(64, false)]
        }
    } else if l_rank >= 1 {
        &[(64, true)]
    } else if plain_dec {
        &[(32, true), (64, true)]
    } else {
        &[(32, true), (32, false), (64, true), (64, false)]
    };
    cands
        .iter()
        .copied()
        .find(|&(bits, signed)| {
            if signed {
                let half: i128 = 1i128 << (bits - 1);
                v >= -half && v < half
            } else {
                v >= 0 && v < (1i128 << bits)
            }
        })
        .or_else(|| cands.last().copied())
}

/// 整数字面量文本是否是**纯十进制**。
///
/// [lex.icon] 的候选链按进位制分岔: 十进制只有 signed 档, 十六进制/八进制/二进制
/// 还穿插 unsigned —— 这条判据在 C 前端 (`src/parser.rs` 的常量类型推导) 与 C++ 侧
/// (`int_literal_candidate_rank`) 原本各有一份。新增 `0o` 前缀时若只改一份, 两侧会
/// 对同一个字面量推出不同类型。**这里是唯一一份**。
pub fn is_decimal_literal_text(text: &str) -> bool {
    let (digits, _) = split_int_lit_suffix(text.trim());
    let d = digits.replace('\'', "");
    !(d.starts_with("0x")
        || d.starts_with("0X")
        || d.starts_with("0b")
        || d.starts_with("0B")
        || d.starts_with("0o")
        || d.starts_with("0O")
        || (d.len() > 1 && d.starts_with('0')))
}

/// 整数字面量文本的量级秩 (32/64): 与 [`int_literal_type`] 共用同一份
/// 候选表, 但只看数值 —— 供只拿得到**值** (后缀已在词法边界剥掉) 的
/// 调用点使用: [`crate::cpp::sema`] 的 `IntLit` 类型标注, 以及
/// [`crate::ssa`] SSA 常量物化的 `int_const_ty`。
pub fn int_literal_rank_only(text: &str) -> Option<u16> {
    int_literal_candidate_rank(text).map(|(bits, _)| bits)
}

/// 剥开整数字面量的后缀: 返回 (数码部分, 后缀部分)。
pub fn split_int_lit_suffix(text: &str) -> (&str, &str) {
    let bytes = text.as_bytes();
    let mut i = bytes.len();
    while i > 0 && matches!(bytes[i - 1], b'u' | b'U' | b'l' | b'L') {
        i -= 1;
    }
    // 全字都是后缀 (如孤立 `u`) 不当成字面量
    if i == 0 {
        return (text, "");
    }
    (&text[..i], &text[i..])
}

/// 剥开浮点字面量的后缀: 返回 (数值部分, 后缀部分)。
///
/// [lex.fcon]: 后缀只表**精度** —— `f`/`F` 是 `float`, `l`/`L` 是
/// `long double`, 无后缀是 `double`。十六进制浮点 (`0x1p3`) 的后缀同样在末尾。
/// 全字都是后缀时不当成字面量 (返回原文与空后缀)。
fn split_float_lit_suffix(text: &str) -> (&str, &str) {
    let bytes = text.as_bytes();
    // 十进制浮点那三枚**两字符**后缀 (`df`/`dd`/`dl` ← `_Decimal32/64/128`) 先认：
    // 它们也以 `d`/`f`/`l` 收尾, 先按单字符剥会把 `0.DD` 剥成 `0.D` 再解不出
    // (实测 `pr80692.c` 的 `-0.DD` 被判 malformed)。十六进制一侧不适用（无此写法）。
    if bytes.len() >= 3 && !text.starts_with("0x") && !text.starts_with("0X") {
        let a = bytes[bytes.len() - 2];
        let b = bytes[bytes.len() - 1];
        let dec_suffix =
            matches!(a, b'D' | b'd') && matches!(b, b'F' | b'f' | b'D' | b'd' | b'L' | b'l');
        if dec_suffix {
            let cut = text.len() - 2;
            return (&text[..cut], &text[cut..]);
        }
    }
    let mut i = bytes.len();
    while i > 0 && matches!(bytes[i - 1], b'f' | b'F' | b'l' | b'L') {
        i -= 1;
    }
    if i == 0 {
        return (text, "");
    }
    (&text[..i], &text[i..])
}

/// 浮点字面量的类型宽度 (32 / 64 / 80 位), 单一真源。
///
/// 早前 C++ 前端把所有浮点常量按 double 建模并在语义入口剥掉后缀, 于是
/// `long double a = 1.0L / 3.0L` 的两个操作数都是 double, 结果只有 53 位精度
/// (实测 dcc `0.333333333333333315` / g++ `0.333333333333333333`), 且
/// `float` 字面量也一样失去 `float` 类型。后缀携带的是**类型**信息, 必须在
/// 语义层用掉而不是丢弃。
pub fn float_literal_bits(text: &str) -> u16 {
    let suffix = split_float_lit_suffix(text).1;
    // `f` = float, `l` = long double; 空后缀 = double。同时出现两个后缀
    // (`1.0fl`) 不是合法字面量, 按 double 处理即可。
    match suffix {
        "f" | "F" => 32,
        "l" | "L" => 80,
        _ => 64,
    }
}

/// 剥掉浮点字面量后缀, 返回可被 `f64::from_str` / [`crate::float80::from_decimal`]
/// 接受的数值部分。
pub fn float_literal_digits(text: &str) -> String {
    split_float_lit_suffix(text).0.to_string()
}

/// 解码字符串字面量**内容** (已去引号) 为真实字节序列。
///
/// 未转义部分按原字节保留 (包括 UTF-8 多字节序列); 无法识别的转义丢弃
/// 反斜杠并保留后一个字符 (`\d` → `d`, 与 GCC 对非标准转义的处理一致)。
/// 末尾**不**追 `\0` —— [lex.string] 要求的终止符由调用方 (`lower_ir`) 补,
/// 以保持 `char[N]` 尺寸/`sizeof` 的算账在一处。
///
/// 两类转义在窄字面量里的字节数不同, 必须分开: `\x` / 八进制截成**一个**字节
/// (实测 g++ `"\xff\x00"` 是 `FF 00`, strlen 仍为 1), 而通用字符名按执行字符集
/// **UTF-8 编码**（实测 g++ `"\u00e9"` 是 `C3 A9`, strlen 为 2）。
pub fn decode_string_escapes(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'\\' {
            // 非法源字节的 PUA 占位 (U+E080..=U+E0FF): 还原成原始字节
            if bytes[i] == 0xEE {
                if let Some(raw) = crate::preproc::pua_mapped_byte(bytes, i) {
                    out.push(raw);
                    i += 3;
                    continue;
                }
            }
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        match decode_escape(bytes, i) {
            Some(d) if d.ucn => {
                push_utf8(&mut out, d.value);
                i += d.used;
            },
            Some(d) => {
                out.push(d.value as u8);
                i += d.used;
            },
            None => {
                i += 1;
                if i < bytes.len() {
                    out.push(bytes[i]);
                    i += 1;
                }
            },
        }
    }
    out
}

/// 把一个码点按 UTF-8 追加到字节缓冲。代理区码点与 > U+10FFFF 的输入按
/// REPLACEMENT CHARACTER 处理 (不会出现在合法源文本里)。
fn push_utf8(out: &mut Vec<u8>, cp: u32) {
    let c = char::from_u32(cp).unwrap_or('\u{FFFD}');
    let mut buf = [0u8; 4];
    out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
}

/// 源码点映射: 非法源字节的 PUA 占位 (U+E080..=U+E0FF) 还原为原始字节值,
/// 其余码点保持不变。宽字符字面量的执行编码以码点为单位, 故先做这一步。
fn src_cp(c: char) -> u32 {
    let cp = c as u32;
    if (0xE080..=0xE0FF).contains(&cp) {
        cp - 0xE000
    } else {
        cp
    }
}

/// 解码**宽**字符串 / 字符字面量内容 (已去引号与前缀) 为码点序列。
///
/// 与 [`decode_string_escapes`] 共用同一份 [`decode_escape`] 转义表, 区别只在输出单位:
/// 宽字面量以码点为单位 (`\x` / 八进制**不**截到 u8, UCN 也不变长), UTF-16/UTF-32
/// 的落盘编码由调用方完成 (见 [`utf16_code_units`])。
pub fn decode_char_units(text: &str) -> Vec<u32> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'\\' {
            let c = text[i..].chars().next().unwrap_or('\0');
            out.push(src_cp(c));
            i += c.len_utf8();
            continue;
        }
        match decode_escape(bytes, i) {
            Some(d) => {
                out.push(d.value);
                i += d.used;
            },
            None => {
                // 未知转义: 丢反斜杠保留后一个字符 (同 GCC)
                i += 1;
                if i < bytes.len() {
                    let c = text[i..].chars().next().unwrap_or('\0');
                    out.push(src_cp(c));
                    i += c.len_utf8();
                }
            },
        }
    }
    out
}

/// 码点 → UTF-16 码元 (需要时展开为代理对)。`u"..."` / `u8` 以外的
/// UTF-16 落盘形态共用这一份, 避开再在三个宽字符串解码器里各写一遍代理对。
pub fn utf16_code_units(cp: u32) -> Vec<u16> {
    if cp <= 0xFFFF {
        vec![cp as u16]
    } else if (0x10000..=0x10FFFF).contains(&cp) {
        let v = cp - 0x10000;
        vec![(0xD800 + (v >> 10)) as u16, (0xDC00 + (v & 0x3FF)) as u16]
    } else {
        // 非法码点: 按截断保留 (不静默吞掉整条字面量)
        vec![cp as u16]
    }
}

/// D65/D66 [lex.string]/1: 字符串字面量的**执行编码** —— 前缀选出的就是数组的
/// **元素类型**, 所以它必须是一个类型层的值, 而不是「解码时顺手判一下前缀字符」。
///
/// 登记的原缺陷正是这一层缺失: 前缀在词法里属于字面量文本的一部分, 类型层只剩
/// `char[N]`, 于是 `char16_t s[] = u"ab"` 被静默编成 3 字节对象 (g++ 是 6)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StrEncoding {
    /// `""` —— 元素 `char`, 一个字节一个码元。
    Narrow,
    /// `L""` —— 元素 `wchar_t` (x86-64 SysV 与 `int` 同宽, 但类型身份不同)。
    Wide,
    /// `u""` —— 元素 `char16_t`, 恒 UTF-16 (补充平面**展开为代理对**, 故码元数
    /// 可以大于码点数 —— 边界推导必须按码元数算)。
    Char16,
    /// `U""` —— 元素 `char32_t`, 恒 UTF-32。
    Char32,
}

impl StrEncoding {
    /// 一个码元的字节宽度。与 `abi_layout` 的 `wchar_t`/`char16_t`/`char32_t`
    /// 尺寸表同一组常量; 这里是**字面量侧**的那一份, 由单位测钉住两者一致。
    pub fn unit_bytes(self) -> usize {
        match self {
            StrEncoding::Narrow => 1,
            StrEncoding::Wide | StrEncoding::Char32 => 4,
            StrEncoding::Char16 => 2,
        }
    }

    /// 后端 (`crate::ast`) 里的**元素类型**: `char16_t` / `char32_t` 有独立节点,
    /// `wchar_t` 在 x86-64 SysV 与 `int` 同形 (后端没有独立 wchar_t)。这与
    /// `IrLowerer::lower_type` 的降级同口径 —— 字节镜像、数组整块拷贝、rodata 发射
    /// 三处共用这一份, 不在每个消费点各抄一张表 (抄第二张就是漂移的开始)。
    pub fn ast_elem_ty(self) -> crate::ast::Type {
        match self {
            StrEncoding::Narrow => crate::ast::Type::Char,
            StrEncoding::Wide => crate::ast::Type::Int,
            StrEncoding::Char16 => crate::ast::Type::Char16,
            StrEncoding::Char32 => crate::ast::Type::Char32,
        }
    }

    /// 该编码对应的**字符类型拼写** —— 诊断文案与「两张元素映射表是否一致」的
    /// 单测都读这一份, 不在每个报错点各抄一遍类型名。
    pub fn char_spelling(self) -> &'static str {
        match self {
            StrEncoding::Narrow => "char",
            StrEncoding::Wide => "wchar_t",
            StrEncoding::Char16 => "char16_t",
            StrEncoding::Char32 => "char32_t",
        }
    }

    /// 本编码下**一段正文**的码元序列 (不含结尾零)。正文是词法层交回的**已规范化**
    /// 形态 —— [lex.raw] 的原文在那一层就写成转义形态 (见 `CppLexer::lex_raw_string`),
    /// 所以这里只有一种解码器, 不存在「这段要不要解转义」的第二判据。
    pub fn units_of(self, text: &str) -> Vec<u32> {
        match self {
            // 窄字面量逐字节 ([lex.string]/1: 执行字符集的字节串), 与既有
            // `decode_string_escapes` 的账完全一致 —— 不重排, 不补 UCN 宽度。
            StrEncoding::Narrow => decode_string_escapes(text)
                .into_iter()
                .map(u32::from)
                .collect(),
            StrEncoding::Wide | StrEncoding::Char32 => decode_char_units(text),
            StrEncoding::Char16 => {
                let mut v = Vec::new();
                for cp in decode_char_units(text) {
                    v.extend(utf16_code_units(cp).into_iter().map(u32::from));
                }
                v
            },
        }
    }
}

/// 一条字符串字面量的完整词法负载: 执行编码 ([lex.string]/1 的前缀) + 拼接后的各段
/// 正文。管线里所有「字面量的内容 / 长度」都从这一份算, 不在消费点各解一次文本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrLexeme {
    pub enc: StrEncoding,
    pub parts: Vec<String>,
}

impl StrLexeme {
    pub fn new(enc: StrEncoding, parts: Vec<String>) -> Self {
        Self { enc, parts }
    }

    /// 码元值序列, 含 [lex.string]/14 要求的结尾零码元。**逐段**解码再拼接 ——
    /// 先把正文并成一条文本再解码会把 `"\1" "2"` 读成一枚八进制 `\12`
    /// ([lex.string]/16 拼接的是解码后的**内容**)。
    pub fn units(&self) -> Vec<u32> {
        let mut out = Vec::new();
        for p in &self.parts {
            out.extend(self.enc.units_of(p));
        }
        out.push(0);
        out
    }

    /// 落盘字节镜像 (小端, 每单元 [`StrEncoding::unit_bytes`] 字节)。数组初值整块拷贝、
    /// `.rodata` 发射、`const char16_t *p = u"ab"` 的指针目标共用这一份。
    pub fn image(&self) -> Vec<u8> {
        let w = self.enc.unit_bytes();
        let mut out = Vec::new();
        for u in self.units() {
            let b = u.to_le_bytes();
            out.extend_from_slice(&b[..w]);
        }
        out
    }
}

/// 文本形式整数常量表达式求值。
///
/// `env` 提供可引用的具名常量 (如已登记的前序枚举常量)。
/// 支持: 整数/字符字面量、具名常量、一元 `+ - ~ !`、括号, 以及 C++ 完整
/// 二元整数运算符优先级 (`|| && | ^ & == != < > << >> + - * / %`)。
/// 无法求值 (未知标识符、函数调用、`sizeof`、三元等) 返回 `None`。
pub fn eval_integer_const_text(text: &str, env: &HashMap<String, i128>) -> Option<i128> {
    let toks = tokenize_const_text(text)?;
    if toks.is_empty() {
        return None;
    }
    let mut p = ConstTextParser { toks, pos: 0, env };
    let v = p.parse_binary(0)?;
    if p.pos != p.toks.len() {
        // 有尾随垃圾 (如 `A B`, `1 2`) → 不是合法常量表达式
        return None;
    }
    Some(v)
}

struct ConstTextParser<'a> {
    toks: Vec<ConstTok<'a>>,
    pos: usize,
    env: &'a HashMap<String, i128>,
}

impl<'a> ConstTextParser<'a> {
    fn peek_tok(&self) -> Option<ConstTok<'a>> {
        self.toks.get(self.pos).cloned()
    }

    fn eat_punct(&mut self, p: &str) -> bool {
        match self.peek_tok() {
            Some(ConstTok::Punct(s)) if s == p => {
                self.pos += 1;
                true
            },
            _ => false,
        }
    }

    /// 二元运算符优先级 (值越小越松)。非二元运算符返回 `None`。
    fn prec(p: &str) -> Option<u8> {
        Some(match p {
            "||" => 0,
            "&&" => 1,
            "|" => 2,
            "^" => 3,
            "&" => 4,
            "==" | "!=" => 5,
            "<" | ">" | "<=" | ">=" => 6,
            "<<" | ">>" => 7,
            "+" | "-" => 8,
            "*" | "/" | "%" => 9,
            _ => return None,
        })
    }

    fn parse_binary(&mut self, min_prec: u8) -> Option<i128> {
        let mut lhs = self.parse_unary()?;
        // 只有标点 token 才可能是二元运算符: peek 到非标点 (或末尾) 即结束
        while let Some(ConstTok::Punct(op)) = self.peek_tok() {
            let prec = match Self::prec(op) {
                Some(p) => p,
                None => break,
            };
            if prec < min_prec {
                break;
            }
            self.pos += 1;
            // 左结合: 右侧用更高优先级
            let rhs = self.parse_binary(prec + 1)?;
            lhs = self.apply_binop(op, lhs, rhs)?;
        }
        Some(lhs)
    }

    fn apply_binop(&self, op: &str, l: i128, r: i128) -> Option<i128> {
        Some(match op {
            "+" => l.wrapping_add(r),
            "-" => l.wrapping_sub(r),
            "*" => l.wrapping_mul(r),
            "/" => {
                if r == 0 {
                    return None;
                }
                l.wrapping_div(r)
            },
            "%" => {
                if r == 0 {
                    return None;
                }
                l.wrapping_rem(r)
            },
            "&" => l & r,
            "|" => l | r,
            "^" => l ^ r,
            "<<" => {
                if !(0..128).contains(&r) {
                    return None;
                }
                l.wrapping_shl(r as u32)
            },
            ">>" => {
                if !(0..128).contains(&r) {
                    return None;
                }
                l.wrapping_shr(r as u32)
            },
            "&&" => i128::from(l != 0 && r != 0),
            "||" => i128::from(l != 0 || r != 0),
            "==" => i128::from(l == r),
            "!=" => i128::from(l != r),
            "<" => i128::from(l < r),
            ">" => i128::from(l > r),
            "<=" => i128::from(l <= r),
            ">=" => i128::from(l >= r),
            _ => return None,
        })
    }

    fn parse_unary(&mut self) -> Option<i128> {
        let op = match self.peek_tok() {
            Some(ConstTok::Punct(p)) if matches!(p, "+" | "-" | "~" | "!") => p,
            _ => return self.parse_primary(),
        };
        self.pos += 1;
        let v = self.parse_unary()?;
        Some(match op {
            "+" => v,
            "-" => v.wrapping_neg(),
            "~" => !v,
            _ => i128::from(v == 0),
        })
    }

    fn parse_primary(&mut self) -> Option<i128> {
        let tok = self.peek_tok()?;
        match tok {
            ConstTok::Num(v) => {
                self.pos += 1;
                Some(v)
            },
            ConstTok::Ident(name) => {
                self.pos += 1;
                self.env.get(name).copied()
            },
            ConstTok::Punct("(") => {
                self.pos += 1;
                let v = self.parse_binary(0)?;
                if !self.eat_punct(")") {
                    return None;
                }
                Some(v)
            },
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, i128)]) -> HashMap<String, i128> {
        pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }

    #[test]
    fn integer_literal_radixes_suffixes_and_separators() {
        assert_eq!(parse_integer_literal_text("42"), Some(42));
        assert_eq!(parse_integer_literal_text(" 0x1F "), Some(31));
        assert_eq!(parse_integer_literal_text("0B1010"), Some(10));
        assert_eq!(parse_integer_literal_text("010"), Some(8));
        assert_eq!(parse_integer_literal_text("1'000"), Some(1000));
        assert_eq!(parse_integer_literal_text("7u"), Some(7));
        assert_eq!(parse_integer_literal_text("8UL"), Some(8));
        assert_eq!(parse_integer_literal_text("0"), Some(0));
    }

    #[test]
    fn integer_literal_rejects_non_literals() {
        assert_eq!(parse_integer_literal_text(""), None);
        assert_eq!(parse_integer_literal_text("A"), None);
        assert_eq!(parse_integer_literal_text("0xZZ"), None);
        assert_eq!(parse_integer_literal_text("1.5"), None);
        assert_eq!(parse_integer_literal_text("12ab"), None);
        assert_eq!(parse_integer_literal_text("u"), None);
    }

    #[test]
    fn enum_style_initializers_fold_with_cpp_precedence() {
        let e = env(&[("A", 1), ("FLAG", 4)]);
        assert_eq!(eval_integer_const_text("A + 2", &e), Some(3));
        assert_eq!(eval_integer_const_text("1 << 3", &e), Some(8));
        assert_eq!(eval_integer_const_text("(1 | FLAG) + 1", &e), Some(6));
        assert_eq!(eval_integer_const_text("1 | FLAG + 1", &e), Some(5));
        assert_eq!(eval_integer_const_text("-A", &e), Some(-1));
        assert_eq!(eval_integer_const_text("~0", &e), Some(-1));
        assert_eq!(eval_integer_const_text("2 + 3 * 4", &e), Some(14));
        assert_eq!(eval_integer_const_text("10 / 2 % 3", &e), Some(2));
        assert_eq!(eval_integer_const_text("0x10 >> 2", &e), Some(4));
        assert_eq!(eval_integer_const_text("'A'", &e), Some(65));
        assert_eq!(eval_integer_const_text("'\\n'", &e), Some(10));
        assert_eq!(eval_integer_const_text("(A)", &e), Some(1));
        assert_eq!(eval_integer_const_text("1 < 2", &e), Some(1));
        assert_eq!(eval_integer_const_text("!A", &e), Some(0));
    }

    #[test]
    fn non_constant_expressions_are_rejected() {
        let e = env(&[("A", 1)]);
        // 未知标识符 / 函数调用 / sizeof / 拖尾垃圾
        assert_eq!(eval_integer_const_text("UNKNOWN", &e), None);
        assert_eq!(eval_integer_const_text("f(1)", &e), None);
        assert_eq!(eval_integer_const_text("sizeof(int)", &e), None);
        assert_eq!(eval_integer_const_text("1 2", &e), None);
        assert_eq!(eval_integer_const_text("(1", &e), None);
        assert_eq!(eval_integer_const_text("", &e), None);
        assert_eq!(eval_integer_const_text("A :: B", &e), None);
    }

    /// 字符串字面量转义解码 ([lex.escape]) —— native 路径上字符串
    /// 字面量不再被占位成整数 0, 必须能真实落 rodata, 这里是它的解码真源。
    #[test]
    fn string_escapes_decode_to_real_bytes() {
        assert_eq!(decode_string_escapes("abc"), b"abc".to_vec());
        assert_eq!(decode_string_escapes("a\\nb"), vec![b'a', b'\n', b'b']);
        assert_eq!(decode_string_escapes("\\t\\r\\a\\b\\f\\v"), vec![9, 13, 7, 8, 12, 11]);
        assert_eq!(decode_string_escapes("\\\\\\'\\\"\\?"), vec![b'\\', b'\'', b'"', b'?']);
        // 八进制最多 3 位; 后面的普通字符不再属于转义
        assert_eq!(decode_string_escapes("\\101B"), vec![b'A', b'B']);
        assert_eq!(decode_string_escapes("\\1109"), vec![b'H', b'9']);
        // 十六进制吸收全部连续十六进制位, 按 u8 模截 (与 GCC 一致)
        assert_eq!(decode_string_escapes("\\x41"), vec![b'A']);
        assert_eq!(decode_string_escapes("\\x41z"), vec![0x41, b'z']);
        assert_eq!(decode_string_escapes("\\x141"), vec![0x41]);
        // 空串 / 非转义反斜杠开头的未知转义: 丢反斜杠保留后一字符
        assert!(decode_string_escapes("").is_empty());
        assert_eq!(decode_string_escapes("\\q"), vec![b'q']);
    }

    /// 字符字面量与字符串字面量共用同一个转义解码器 (单一真源):
    /// `'\\101'` / `'\\x41'` / `'A'` 必须同值。
    #[test]
    fn char_literal_shares_the_string_escape_decoder() {
        let e = env(&[]);
        assert_eq!(eval_integer_const_text("'A'", &e), Some(65));
        assert_eq!(eval_integer_const_text("'\\101'", &e), Some(65));
        assert_eq!(eval_integer_const_text("'\\x41'", &e), Some(65));
        assert_eq!(eval_integer_const_text("'\\n'", &e), Some(10));
        assert_eq!(eval_integer_const_text("'\\\\'", &e), Some(92));
        assert_eq!(eval_integer_const_text("'\\''", &e), Some(39));
    }

    /// 整/浮分类矩阵（正负双向）。两边都必须非空：空表会让循环假全绿。
    #[test]
    fn literal_kind_matrix_is_two_sided() {
        let ints = [
            "0",
            "42",
            "0x004e",
            "0x1e",
            "0x1e8",
            "0xFF",
            "0xFFE",
            "0xdeadbeef",
            "0xDEADBEEF",
            "0xFFu",
            "0x1eUL",
            "0xFEul",
            "0XABCDEF",
            "1'000'000",
            "0b101",
            "0755",
            "10",
        ];
        let floats = [
            "1e3", "1E3", ".5", ".0001", "1.5f", "3.", "2.0E10", "0x1p2", "0x1.8p3", "0x1p-2",
            "0x1P3F",
        ];
        for t in ints {
            assert!(!is_floating_literal_text(t), "`{t}` 是整数字面量, 却被判成浮点");
        }
        for t in floats {
            assert!(is_floating_literal_text(t), "`{t}` 是浮点字面量, 却被判成整数");
        }
        assert!(ints.len() >= 15 && floats.len() >= 8);
    }

    /// 词法截断回接谓词：只允许以指数记号结尾的**十进制**文本。
    /// 十六进制里 `e` 是数字, `0x1e` 必须不接回 (D59 的第二半边)。
    #[test]
    fn truncated_exponent_predicate_is_radix_aware() {
        // 正项包含前导点形式：`.5e-1` 的词法截断文本就是 `.5e`（[lex.fcon] 允许
        // 省略整数部分）, 少了这一条会把回接前的 `Dot`+`.5e`+`-`+`1` 误读成 `-1`。
        for t in ["1.0e", "2E", "1e", ".5e", ".25e", "3.E"] {
            assert!(is_truncated_exponent_text(t), "`{t}` 应被当成截断的指数");
        }
        for t in ["0x1e", "0X1E", "1.0", "e", "0x1p", ".5", "5e-1"] {
            assert!(!is_truncated_exponent_text(t), "`{t}` 不是截断的十进制指数");
        }
    }

    /// 整数字面量真源的取值矩阵：多基数 / `'` 分隔符 / u·l 后缀 / 前导符号 / 超 i64。
    #[test]
    fn integer_literal_text_covers_all_radices_and_suffixes() {
        assert_eq!(parse_integer_literal_text("0x004e"), Some(78));
        assert_eq!(parse_integer_literal_text("0x1e8"), Some(488));
        assert_eq!(parse_integer_literal_text("0b101"), Some(5));
        assert_eq!(parse_integer_literal_text("0o17"), Some(15));
        assert_eq!(parse_integer_literal_text("0755"), Some(493));
        assert_eq!(parse_integer_literal_text("1'000'000"), Some(1_000_000));
        assert_eq!(parse_integer_literal_text("0xFFu"), Some(255));
        assert_eq!(parse_integer_literal_text("42LL"), Some(42));
        assert_eq!(parse_integer_literal_text("-17"), Some(-17));
        assert_eq!(parse_integer_literal_text("+3"), Some(3));
        // 超 i64 的十六进制: i128 真源能完整容纳 (旧的手写复制会静默给 0)
        assert_eq!(
            parse_integer_literal_text("0xFFFFFFFFFFFFFFFF"),
            Some(18_446_744_073_709_551_615)
        );
        // 拒项: 非字面量文本一律 None, 不能当 0 默默过去
        for bad in ["", "abc", "1.5", "1-2", "0x", "''"] {
            assert_eq!(parse_integer_literal_text(bad), None, "`{bad}` 不是整数字面量");
        }
    }

    /// `char_literal_value` 只认**整段**是一个字符字面量的文本 (表达式交给上层)。
    #[test]
    fn char_literal_value_requires_whole_text() {
        assert_eq!(char_literal_value("'A'"), Some(65));
        assert_eq!(char_literal_value("'\\x41'"), Some(65));
        assert_eq!(char_literal_value("'\\a'"), Some(7));
        assert_eq!(char_literal_value("'A' + 1"), None);
        assert_eq!(char_literal_value("42"), None);
    }

    /// 转义表真源 [`decode_escape`] 的逐项规则 (值为 g++ 交叉实测)。
    #[test]
    fn decode_escape_covers_all_notations() {
        let cases: &[(&str, Option<(u32, usize, bool)>)] = &[
            (r"\n", Some((10, 2, false))),
            (r"\t", Some((9, 2, false))),
            (r"\r", Some((13, 2, false))),
            (r"\a", Some((7, 2, false))),
            (r"\b", Some((8, 2, false))),
            (r"\f", Some((12, 2, false))),
            (r"\v", Some((11, 2, false))),
            (r"\e", Some((27, 2, false))),
            (r"\\", Some((92, 2, false))),
            (r"\'", Some((39, 2, false))),
            (r"\?", Some((63, 2, false))),
            // 八进制: 最多 3 位, 值不截断 (按目标宽度截断是调用方的事)
            (r"\0", Some((0, 2, false))),
            (r"\101", Some((65, 4, false))),
            (r"\010", Some((8, 4, false))),
            (r"\1019", Some((65, 4, false))), // 第 4 位 `9` 不是八进制位
            // 十六进制: 吸收全部连续十六进制位 (旧复制实现硬截 2 位)
            (r"\x41", Some((65, 4, false))),
            (r"\x7", Some((7, 3, false))),
            (r"\x141414141", Some((0x4141_4141, 11, false))),
            // 通用字符名: \u 恰好 4 位 / \U 恰好 8 位; GCC 扩展 \u{...} 亦接受
            (r"\u00e9", Some((0xE9, 6, true))),
            (r"\u{e9}", Some((0xE9, 6, true))),
            (r"\U0001F600", Some((0x1F600, 10, true))),
            // 拒项: 转义表不认识的形态一律 None, 调用方按 GCC 丢反斜杠保留原字符
            (r"\z", None),
            (r"\u12", None), // `\u` 不足 4 位
            (r"\x", None),   // 十六进制一位都没有
            (r"\", None),    // 反斜杠后无字符
        ];
        for (text, want) in cases {
            let got = decode_escape(text.as_bytes(), 0).map(|d| (d.value, d.used, d.ucn));
            assert_eq!(got, *want, "{text:?} 的转义解码不符");
        }
    }

    /// 未知转义的落盘形状: 丢反斜杠保留字符 (实测 g++ 的 `\z` 只有 1 字节 `z`)。
    #[test]
    fn unknown_escape_drops_backslash_like_gcc() {
        assert_eq!(decode_string_escapes(r"\z"), b"z".to_vec());
        assert_eq!(decode_string_escapes(r"a\z"), b"az".to_vec());
        assert_eq!(decode_char_units(r"\z"), vec![0x7A]);
    }

    /// 窄字面量: \x / 八进制出**一个**字节, 通用字符名按执行字符集 UTF-8 出多字节。
    #[test]
    fn narrow_bytes_vs_universal_char_names() {
        assert_eq!(decode_string_escapes(r"\xff\x00"), vec![0xFF, 0x00]);
        assert_eq!(decode_string_escapes(r"\101\102"), vec![0x41, 0x42]);
        assert_eq!(decode_string_escapes("abc"), b"abc".to_vec());
        // 实测 g++: "\u00e9" 的 strlen 是 2 (C3 A9), 而 "\xe9" 只有 1 字节 E9
        assert_eq!(decode_string_escapes(r"\u00e9"), vec![0xC3, 0xA9]);
        assert_eq!(decode_string_escapes(r"\xe9"), vec![0xE9]);
    }

    /// 宽字面量以**码点**为单位 (不截到 u8); UTF-16 代理对全仓只有一份实现。
    #[test]
    fn wide_units_and_utf16() {
        assert_eq!(decode_char_units(r"\a"), vec![7]);
        assert_eq!(decode_char_units(r"\101"), vec![65]);
        assert_eq!(decode_char_units(r"\u00e9"), vec![0xE9]);
        assert_eq!(decode_char_units(r"\U0001F600"), vec![0x1F600]);
        assert_eq!(decode_char_units(r"\xff"), vec![0xFF]);
        assert_eq!(utf16_code_units(0x41), vec![0x41]);
        assert_eq!(utf16_code_units(0x1F600), vec![0xD83D, 0xDE00]);
    }

    /// 整段字符字面量文本的值 (枚举量 / case 标签 / `#if` 共用这一条路径)。
    #[test]
    fn char_literal_text_values() {
        for (text, want) in [
            (r"'A'", 65i128),
            (r"'\a'", 7),
            (r"'\101'", 65),
            (r"'\x41'", 65),
            (r"'\0'", 0),
            (r"'\010'", 8),
            // 未知转义丢反斜杠保留字符 (实测 g++ 是 66)
            (r"'\B'", 66),
            // 多字符常量按执行字符集字节大端折叠 (实测 g++ 是 0x4142)
            (r"'\101\102'", 0x4142),
            (r"'ab'", 0x6162),
            // 转义里的引号不得当成收尾引号
            (r"'\''", 39),
            // 转义里的双引号同样不得当成收尾引号 (raw 串无法表达, 用普通串)
            ("'\\\"'", 34),
        ] {
            assert_eq!(char_literal_value(text), Some(want), "{text:?} 值不符");
        }
        // 拒项: 空正文与未闭合都不是字符字面量, 不能静默当 0 过去
        for bad in ["''", r"'A", r"'\1", "AB"] {
            assert_eq!(char_literal_value(bad), None, "`{bad:?}` 不是字符字面量");
        }
    }

    /// 已经剥掉引号的转义正文与整段字面量必须同值 (两处曾有各自的表)。
    #[test]
    fn char_escape_body_matches_char_literal() {
        for (body, lit) in [
            (r"\n", r"'\n'"),
            (r"\101", r"'\101'"),
            (r"\x41", r"'\x41'"),
            (r"\B", r"'\B'"), // 未知转义: 两侧都得是 66
            (r"\101\102", r"'\101\102'"),
        ] {
            assert_eq!(
                i128::from(char_escape_body_value(body)),
                char_literal_value(lit).unwrap_or(-1),
                "正文 `{body:?}` 与整段 `{lit:?}` 不一致"
            );
        }
        assert_eq!(char_escape_body_value(r"\101\102"), 0x4142);
        assert_eq!(char_escape_body_value(""), 0);
    }

    /// 浮点字面量文本的唯一入口：十进制按原样、十六进制按 [lex.fcon]，两侧都不得
    /// 把解不出的文本静默当成 0 (D61)。期望值全部取自 g++ 实测。
    #[test]
    fn float_literal_text_values() {
        for (text, want) in [
            ("1.5", 1.5f64),
            (".5e-1", 0.05), // D51: 省略整数部分
            ("0x1p3", 8.0),  // 十六进制浮点
            ("0x1.8p1", 3.0),
            ("2.5f", 2.5), // 后缀是**类型**不是数值
            ("3.0L", 3.0),
            ("1'000.5", 1000.5), // C++14 数字分隔符
        ] {
            assert_eq!(float_literal_value(text), Some(want), "{text:?} 值不符");
        }
        // 解不出必须是 None, 调用点据此登记诊断 (旧形状在这里一律给 0)
        for bad in ["", "abc", "1.2.3", "0x1p", "1e+"] {
            assert_eq!(float_literal_value(bad), None, "`{bad:?}` 不是合法浮点字面量");
        }
    }

    /// `float` 一档：十进制直接按 f32 舍入，十六进制不再「不认就 0」。
    /// (实测 g++ `float fa = 0x1p3f;` 是 8.0f)
    #[test]
    fn float32_literal_text_values() {
        assert_eq!(float_literal_value_f32("0x1p3f"), Some(8.0f32));
        assert_eq!(float_literal_value_f32("1'000.5f"), Some(1000.5f32));
        assert_eq!(float_literal_value_f32("0.1"), Some(0.1f32));
        assert_eq!(float_literal_value_f32("0x1p"), None);
    }
}
