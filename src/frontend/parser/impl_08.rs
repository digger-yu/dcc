fn parse_int_lit_opt(s: &str) -> Option<i128> {
    // 多基数 / 后缀 / C++14 分隔符的规则不在此复制 —— 走 C++ 侧同一真源
    // [`crate::cpp::const_text::parse_integer_literal_text`]。旧实现是第五份手写四
    // 分支, 而且不认 `1'000` 分隔符。
    //
    // 真源只剥标准整数后缀 u/U/l/L; GNU 复数后缀 i/I/j/J 在本仓词法里会跟着整数字面量
    // 一起传进来, 故先在本侧剥掉再交给真源 (旧实现同样自行剥)。
    let body = s.trim_end_matches(|c: char| "iIjJ".contains(c));
    crate::cpp::const_text::parse_integer_literal_text(body)
}

/// 解析浮点字面量后缀, 返回 (剥离后缀后的文本, 类型).
///
/// 覆盖 C 标准的 f/F (float) 与 l/L (long double), 以及 C23 扩展浮点字面量
/// 后缀 f16/f32/f64/f128/f32x/f64x/f128x (大小写不敏感). 多字符后缀必须先于
/// 单字符匹配: `1.5f128` 若按单字符先剥 `f`, 会留下 `1.5` 却把 `128` 当尾数
/// 误解析 → 必须整串识别. 虚数后缀 i/I/j/J 由调用方先行剥除.
pub fn strip_float_suffix(s: &str) -> Option<(&str, Type)> {
    let n = s.len();
    // code: 0 = float, 1 = double, 2 = long double
    const SUFS: &[(&str, u8)] = &[
        ("f16", 0),
        ("f32", 0),
        ("f64", 1),
        ("f128", 3),
        ("f32x", 1),
        ("f64x", 2),
        ("f128x", 3),
        // 十进制浮点 (ISO/IEC TS 18661-2) 字面量后缀。dcc 的
        // `_Decimal32/64/128` 已按宽度分别映射到 float/double/long double
        // (见类型说明符那一臂)，字面量沿用同一映射，否则 `1.2df` 会被
        // 剥成 `1.2d` 再判为 malformed。
        ("df", 0),
        ("dd", 1),
        ("dl", 2),
    ];
    for (suf, code) in SUFS {
        if n >= suf.len() && s[n - suf.len()..].eq_ignore_ascii_case(suf) {
            let ty = match code {
                0 => Type::Float,
                1 => Type::Double,
                2 => Type::LongDouble,
                _ => Type::Float128,
            };
            return Some((&s[..n - suf.len()], ty));
        }
    }
    if s.ends_with('f') || s.ends_with('F') {
        return Some((&s[..n - 1], Type::Float));
    }
    if s.ends_with('l') || s.ends_with('L') {
        return Some((&s[..n - 1], Type::LongDouble));
    }
    // GCC 扩展 binary128 字面量后缀 q/Q (如 `1.0q`、`0x1.0p112q`)。
    if s.ends_with('q') || s.ends_with('Q') {
        return Some((&s[..n - 1], Type::Float128));
    }
    None
}

/// 解析字符串字面量内容（不含末尾 NUL 终止符）。
/// 相邻字符串拼接时由调用方负责在最终数据后补 NUL，
/// 避免中间字符串的 NUL 嵌入结果（如 "a" "b" → "a\0b"）。
fn parse_str(raw: &str) -> Vec<u8> {
    // 转义表的全仓唯一真源在 [`crate::cpp::const_text::decode_string_escapes`]:
    // 旧实现在这里另写一份 `match`, 且对未知转义**保留反斜杠**, 于是 "\z" 得 2
    // 字节而 g++ 是 1 字节 'z'; 八进制/十六进制的位数上限也与真源不同 (旧表硬截 2 位)。
    let inner = &raw[1..raw.len() - 1];
    crate::cpp::const_text::decode_string_escapes(inner)
}

/// 将窄字符串每字节零扩展为 `wchar_sz` (2 或 4) 字节的 wchar_t
fn widen_to_wchar(dst: &mut Vec<u8>, narrow: &[u8], wchar_sz: usize) {
    for &b in narrow {
        dst.push(b);
        dst.extend(std::iter::repeat_n(0u8, wchar_sz - 1));
    }
}

/// 剥掉宽字符串/字符字面量的 execution-prefix (`L` / `u` / `U` / `u8`) 与两侧引号,
/// 返回正文。真源调用点共用, 不再在每个解码器里各写一遍 if/else。
fn strip_wide_prefix(raw: &str) -> &str {
    let body = raw.trim_start_matches(|c| c != '"' && c != '\'');
    if body.len() < 2 {
        return "";
    }
    &body[1..body.len() - 1]
}

/// Parse wide string literal L"..." to UTF-32LE bytes (4 bytes per wchar_t)
/// or UTF-16LE bytes (2 bytes per wchar_t) when short_wchar is true.
fn parse_wide_str(raw: &str, short_wchar: bool) -> Vec<u8> {
    // 码点序列走真源 [`crate::cpp::const_text::decode_char_units`], 这里只做落盘编码。
    // 旧实现在此另写一份转义表: 缺 \a \b \f \v (L"\a" 得 97 而 g++ 是 7),
    // \u 只认花括号形态 (L"\u00e9" 得 0 而 g++ 是 233), 也没有 \U。
    let inner = strip_wide_prefix(raw);
    let mut d = vec![];
    for cp in crate::cpp::const_text::decode_char_units(inner) {
        if short_wchar {
            for unit in crate::cpp::const_text::utf16_code_units(cp) {
                d.extend_from_slice(&unit.to_le_bytes());
            }
        } else {
            d.extend_from_slice(&cp.to_le_bytes());
        }
    }
    // parse_wide_str 不添加 NUL 终止符, 与 parse_str 保持一致.
    // 调用方负责在拼接后的最终数据末尾补 NUL.
    d
}

/// Parse u"..." or u'...' char16_t literal to UTF-16LE bytes
fn parse_char16_str(raw: &str) -> Vec<u8> {
    // 与 parse_wide_str 共用真源转义表, 差别只在 char16_t 恒为 UTF-16 且自带 NUL。
    // 旧实现另写第三份转义表: 没有 \a \b \f \v、没有 \U、没有八进制,
    // u"\101" 的第一个单元因此是 '1' (0x31) 而 g++ 是 65。
    let inner = strip_wide_prefix(raw);
    let mut d = vec![];
    for cp in crate::cpp::const_text::decode_char_units(inner) {
        for unit in crate::cpp::const_text::utf16_code_units(cp) {
            d.extend_from_slice(&unit.to_le_bytes());
        }
    }
    // null terminator (2 bytes of zero)
    d.extend_from_slice(&0u16.to_le_bytes());
    d
}

/// Parse U"..." or U'...' char32_t literal to UTF-32LE bytes
fn parse_char32_str(raw: &str) -> Vec<u8> {
    // 与 parse_wide_str 共用真源转义表, 差别只在 char32_t 恒为 UTF-32 且自带 NUL。
    let inner = strip_wide_prefix(raw);
    let mut d = vec![];
    for cp in crate::cpp::const_text::decode_char_units(inner) {
        d.extend_from_slice(&cp.to_le_bytes());
    }
    // null terminator (4 bytes of zero)
    d.extend_from_slice(&0u32.to_le_bytes());
    d
}

/// Parse a character constant (single or multi-character).
/// C89 6.1.3.4: multi-character constants like 'ab' have type int,
/// value is implementation-defined (GCC: big-endian concatenation).
/// 'ab' = ('a' << 8) | 'b', 'abc' = ('a' << 16) | ('b' << 8) | 'c'
fn parse_chr(raw: &str) -> i128 {
    let inner = &raw[1..raw.len() - 1];
    if inner.is_empty() {
        return 0;
    }
    // 执行字符集字节由真源给出 (与窄字符串共用同一份转义表), 这里只做 [lex.con] 的
    // 多字符常量折叠: 逐字节大端拼接, 与 GCC 一致 (实测 g++ '\101\102' == 0x4142,
    // 窄字符常量里的 UCN 按执行字符集字节折叠, '\u00e9' == 0xC3A9)。
    //
    // 已知目标相关处: 单字节高位常量 (如 '\x80') 在 x86-64 g++ 上按 signed char
    // 得 -128, 而 aarch64/riscv 的 char 无符号得 128。dcc 尚未建模 char 符号性,
    // 这里取**无符号**一侧 (已知的 char-signedness 缺口)。
    let bytes = crate::cpp::const_text::decode_string_escapes(inner);
    let mut result: i128 = 0;
    for &b in &bytes {
        result = (result << 8) | i128::from(b);
    }
    result
}
