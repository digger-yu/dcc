impl Preprocessor {
    fn expand_with_disabled_inner(
        &mut self,
        text: &str,
        disabled: &HashSet<String>,
        map: LineMap,
    ) -> String {
        let mut out = std::mem::take(&mut self.expand_buf);
        out.clear();
        out.reserve(text.len());
        let bytes = text.as_bytes();
        let len = bytes.len();
        let mut i = 0;
        // 当前文本内已消费的换行数 (0-based): __LINE__ = map.line(nl)
        let mut nl: u32 = 0;

        while i < len {
            // raw 字符串整段原样拷贝: 正文里的宏名不是展开对象, `"` 也不结束
            // 字面量 ([lex.raw] 的收尾是 `)` + d-char-seq + `"`)。
            if let Some((dl, body)) = RawTrack::raw_open(text, i, self.cpp_mode) {
                let close = RawTrack::raw_close(&dl);
                let end = match text[body..].find(&close) {
                    Some(k) => body + k + close.len(),
                    None => len,
                };
                nl += text[i..end].matches('\n').count() as u32;
                out.push_str(&text[i..end]);
                i = end;
                continue;
            }
            // 跳过字符串字面量
            if bytes[i] == b'"' {
                out.push('"');
                i += 1;
                while i < len && bytes[i] != b'"' {
                    if bytes[i] == b'\\' && i + 1 < len {
                        out.push('\\');
                        i += 1;
                        out.push(bytes[i] as char);
                        i += 1;
                    } else if bytes[i] < 128 {
                        out.push(bytes[i] as char);
                        i += 1;
                    } else {
                        // Non-ASCII: copy full UTF-8 character
                        let char_len = match bytes[i] {
                            0..=127 => 1,
                            192..=223 => 2,
                            224..=239 => 3,
                            240..=247 => 4,
                            _ => 1,
                        };
                        out.push_str(unsafe {
                            std::str::from_utf8_unchecked(&bytes[i..i + char_len])
                        });
                        i += char_len;
                    }
                }
                if i < len {
                    out.push('"');
                    i += 1;
                }
                continue;
            }
            // 跳过字符字面量
            if bytes[i] == b'\'' {
                out.push('\'');
                i += 1;
                while i < len && bytes[i] != b'\'' && bytes[i] != b'\n' {
                    if bytes[i] == b'\\' && i + 1 < len {
                        out.push('\\');
                        i += 1;
                        out.push(bytes[i] as char);
                        i += 1;
                    } else if bytes[i] < 128 {
                        out.push(bytes[i] as char);
                        i += 1;
                    } else {
                        // Non-ASCII: copy full UTF-8 character
                        let char_len = match bytes[i] {
                            0..=127 => 1,
                            192..=223 => 2,
                            224..=239 => 3,
                            240..=247 => 4,
                            _ => 1,
                        };
                        out.push_str(unsafe {
                            std::str::from_utf8_unchecked(&bytes[i..i + char_len])
                        });
                        i += char_len;
                    }
                }
                if i < len && bytes[i] == b'\'' {
                    out.push('\'');
                    i += 1;
                }
                continue;
            }
            // pp-number: 数字开头的 token 整体跳过 (含后缀 F/L/U/LL/i/j 等),
            // 防止 0.0F 中的 F 被当作标识符展开为宏值。
            // C 标准 pp-number 语法: 以数字或 ".数字" 开头, 后续可含
            // 数字/字母/./e/E/p/P/+/-/' 等, 直到不匹配的字符为止。
            if bytes[i].is_ascii_digit()
                || (bytes[i] == b'.' && i + 1 < len && bytes[i + 1].is_ascii_digit())
            {
                let start = i;
                i += 1;
                while i < len {
                    let c = bytes[i];
                    if c.is_ascii_alphanumeric() || c == b'_' || c == b'.' {
                        i += 1;
                    } else if (c == b'e' || c == b'E' || c == b'p' || c == b'P')
                        && i + 1 < len
                        && (bytes[i + 1] == b'+' || bytes[i + 1] == b'-')
                    {
                        i += 2; // exponent + sign
                    } else if c == b'\'' && i + 1 < len && bytes[i + 1].is_ascii_alphanumeric() {
                        i += 2; // C23 digit separator
                    } else {
                        break;
                    }
                }
                out.push_str(unsafe { std::str::from_utf8_unchecked(&bytes[start..i]) });
                continue;
            }
            // 标识符
            if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
                let start = i;
                while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let ident = unsafe { std::str::from_utf8_unchecked(&bytes[start..i]) };

                // 宽/Unicode 字面量前缀: L'x'/L"x"/u'x'/U"x"/u8"x" 等
                // 前缀与引号之间不允许空白; 若匹配则整体输出, 不做宏展开
                if (ident == "L" || ident == "u" || ident == "U" || ident == "u8")
                    && i < len
                    && (bytes[i] == b'\'' || bytes[i] == b'"')
                {
                    let quote = bytes[i];
                    out.push_str(ident);
                    out.push(quote as char);
                    i += 1; // skip opening quote
                    while i < len && bytes[i] != quote {
                        if bytes[i] == b'\\' && i + 1 < len {
                            out.push('\\');
                            i += 1;
                            out.push(bytes[i] as char);
                            i += 1;
                        } else if bytes[i] == b'\n' {
                            break;
                        } else if bytes[i] < 128 {
                            out.push(bytes[i] as char);
                            i += 1;
                        } else {
                            let char_len = match bytes[i] {
                                0..=127 => 1,
                                192..=223 => 2,
                                224..=239 => 3,
                                240..=247 => 4,
                                _ => 1,
                            };
                            out.push_str(unsafe {
                                std::str::from_utf8_unchecked(&bytes[i..i + char_len])
                            });
                            i += char_len;
                        }
                    }
                    if i < len && bytes[i] == quote {
                        out.push(quote as char);
                        i += 1;
                    }
                    continue;
                }

                // 特殊内建宏
                if ident == "__FILE__" {
                    let mut file_str = self.file.clone();
                    // Apply -fmacro-prefix-map remappings
                    for (old, new) in &self.macro_prefix_maps {
                        if file_str.starts_with(old.as_str()) {
                            file_str = format!("{}{}", new, &file_str[old.len()..]);
                            break;
                        }
                    }
                    out.push_str(&format!("\"{}\"", file_str));
                    continue;
                }
                if ident == "__LINE__" {
                    // 应用 #line 重映射
                    let phys_line = map.line(nl);
                    let remapped = self.apply_line_remapping(phys_line);
                    out.push_str(&remapped.to_string());
                    continue;
                }
                if ident == "__DATE__" {
                    out.push_str(&format!("\"{}\"", self.compile_date));
                    continue;
                }
                if ident == "__TIME__" {
                    out.push_str(&format!("\"{}\"", self.compile_time));
                    continue;
                }
                // __TIMESTAMP__: 当前源文件的最后修改时间
                // 格式: "Day Mon DD HH:MM:SS YYYY" (如 "Tue Jul  9 10:30:45 2026")
                if ident == "__TIMESTAMP__" {
                    let ts = self.file_timestamp();
                    out.push_str(&format!("\"{}\"", ts));
                    continue;
                }
                // __COUNTER__: 每次访问自增, 共享 preproc 实例
                // 跨宏嵌套展开保持单一计数
                if ident == "__COUNTER__" {
                    let v = self.counter;
                    self.counter = self.counter.wrapping_add(1);
                    out.push_str(&v.to_string());
                    continue;
                }
                // __BASE_FILE__: 主源文件名 (不随 #include 变化)
                // GCC 兼容: 展开为带引号的字符串字面量
                if ident == "__BASE_FILE__" {
                    out.push_str(&format!("\"{}\"", self.base_file));
                    continue;
                }
                // __INCLUDE_LEVEL__: 当前 include 嵌套深度
                // 主文件为 0, 第一层 include 为 1, 以此类推
                if ident == "__INCLUDE_LEVEL__" {
                    out.push_str(&self.include_level.to_string());
                    continue;
                }

                // C99 _Pragma("...") 操作符: 把字符串字面量当作 #pragma 处理
                // 把 _Pragma(...) 整体吃掉, 然后调用 process_directive 内部逻辑
                if ident == "_Pragma" {
                    let mut j = i;
                    while j < len && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < len && bytes[j] == b'(' {
                        let paren_start = j;
                        j += 1;
                        while j < len && bytes[j].is_ascii_whitespace() {
                            j += 1;
                        }
                        if j < len && bytes[j] == b'"' {
                            // 直接字符串字面量: _Pragma("...")
                            j += 1;
                            let content_start = j;
                            while j < len && bytes[j] != b'"' {
                                if bytes[j] == b'\\' && j + 1 < len {
                                    j += 2;
                                    continue;
                                }
                                j += 1;
                            }
                            let raw =
                                unsafe { std::str::from_utf8_unchecked(&bytes[content_start..j]) };
                            let pragma_text = Self::unescape_string(raw);
                            if j < len {
                                j += 1;
                            } // 跳过 "
                            while j < len && bytes[j] != b')' {
                                j += 1;
                            }
                            if j < len {
                                j += 1;
                            } // 跳过 )
                            i = j;
                            if let Ok(mut v) = self.pending_pragmas.try_borrow_mut() {
                                v.push((pragma_text, map.line(nl).max(1)));
                            }
                            continue;
                        }
                        // 非直接字符串: _Pragma(expr) — 先提取参数并展开宏
                        // 提取括号内完整参数 (处理嵌套括号)
                        let arg_start = paren_start + 1;
                        let mut depth = 1;
                        let mut k = arg_start;
                        while k < len && depth > 0 {
                            if bytes[k] == b'(' {
                                depth += 1;
                            } else if bytes[k] == b')' {
                                depth -= 1;
                            }
                            if depth > 0 {
                                k += 1;
                            }
                        }
                        let arg_text =
                            unsafe { std::str::from_utf8_unchecked(&bytes[arg_start..k]) };
                        // 展开宏参数 (用当前行号构造 phys_lines)
                        let cur_line = map.line(nl);
                        let expanded = self.expand_macros(arg_text.trim(), &[cur_line]);
                        let expanded_trimmed = expanded.trim();
                        if expanded_trimmed.starts_with('"')
                            && expanded_trimmed.ends_with('"')
                            && expanded_trimmed.len() >= 2
                        {
                            // 展开结果是字符串字面量
                            let inner = &expanded_trimmed[1..expanded_trimmed.len() - 1];
                            let pragma_text = Self::unescape_string(inner);
                            i = k + 1; // 跳过 )
                            if let Ok(mut v) = self.pending_pragmas.try_borrow_mut() {
                                v.push((pragma_text, map.line(nl).max(1)));
                            }
                            continue;
                        }
                        // 展开后仍非字符串, 跳过
                        i = k + 1;
                        continue;
                    }
                    // 解析失败, 跳过整个 _Pragma(...) 表达式
                    let mut j = i;
                    let mut depth = 0;
                    while j < len {
                        if bytes[j] == b'(' {
                            depth += 1;
                        } else if bytes[j] == b')' {
                            if depth == 0 {
                                j += 1;
                                break;
                            }
                            depth -= 1;
                            if depth == 0 {
                                j += 1;
                                break;
                            }
                        }
                        j += 1;
                    }
                    i = j;
                    continue;
                }

                // __has_attribute(xxx) / __has_builtin(xxx) / __has_feature(xxx)
                // __has_extension(xxx): Clang 兼容, 等价 __has_feature 但含标准基线
                // __has_c_attribute(xxx): C23 属性检测
                // __has_cpp_attribute(xxx): C++20 属性检测
                if ident == "__has_attribute"
                    || ident == "__has_builtin"
                    || ident == "__has_feature"
                    || ident == "__has_extension"
                    || ident == "__has_c_attribute"
                    || ident == "__has_cpp_attribute"
                {
                    let mut j = i;
                    while j < len && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < len && bytes[j] == b'(' {
                        j += 1;
                        let mut depth = 1;
                        let arg_start = j;
                        while j < len && depth > 0 {
                            if bytes[j] == b'(' {
                                depth += 1;
                            } else if bytes[j] == b')' {
                                depth -= 1;
                            }
                            if depth > 0 {
                                j += 1;
                            }
                        }
                        let arg = unsafe { std::str::from_utf8_unchecked(&bytes[arg_start..j]) };
                        let arg = arg.trim().to_string();
                        let val = if ident == "__has_attribute" {
                            if Self::is_known_attribute(&arg) {
                                "1"
                            } else {
                                "0"
                            }
                        } else if ident == "__has_c_attribute" {
                            if Self::is_known_c_attribute(&arg) {
                                "1"
                            } else {
                                "0"
                            }
                        } else if ident == "__has_cpp_attribute" {
                            Self::cpp_attribute_value(&arg)
                        } else if ident == "__has_builtin" {
                            if Self::is_known_builtin(&arg) {
                                "1"
                            } else {
                                "0"
                            }
                        } else if ident == "__has_feature" {
                            if Self::is_known_feature(&arg) {
                                "1"
                            } else {
                                "0"
                            }
                        } else if ident == "__has_extension" {
                            // Clang 语义: __has_extension 等价于 __has_feature
                            // 但额外包含已成为标准基线的特性. 对 dcc 而言
                            // 两者委托同一检测函数即可.
                            if Self::is_known_feature(&arg) {
                                "1"
                            } else {
                                "0"
                            }
                        } else {
                            "0"
                        };
                        out.push_str(val);
                        if j < len {
                            j += 1;
                        } // skip )
                        i = j;
                        continue;
                    }
                }

                // #pragma GCC poison: 检查标识符是否被禁用
                // 系统头文件中豁免 (与 GCC 行为一致)
                if self.poisoned_ids.contains(ident) && !self.system_header {
                    let line = map.line(nl);
                    self.diags.push(self.err_at(
                        "E0210",
                        format!("attempt to use poisoned \"{}\"", ident),
                        line,
                    ));
                }

                // 检查是否在禁用集中 (paint blue)
                if disabled.contains(ident) {
                    if std::env::var("DCC_PP_DEBUG").is_ok() && ident == "asm_inline" {
                        let d = EXPAND_DEPTH.with(|c| c.get());
                        eprintln!("[pp-debug] PAINT_BLUE asm_inline depth={} file={} dis={:?} text_hdr={:?}", d, self.file, disabled, &text[..text.len().min(60)]);
                    }
                    // 写占位符而不是原名：涂蓝是 token 级的，跨外层重扫也必须
                    // 生效（见 painted_tokens 字段注释）。
                    let idx = self.painted_tokens.len();
                    self.painted_tokens.push(ident.to_string());
                    out.push('\u{3}');
                    out.push_str(&idx.to_string());
                    out.push('\u{3}');
                    continue;
                }

                if let Some(def) = self.macros.get(ident).cloned() {
                    self.note_identity_read(ident);
                    if std::env::var("DCC_PP_DEBUG").is_ok() && ident == "asm_inline" {
                        let d = EXPAND_DEPTH.with(|c| c.get());
                        eprintln!("[pp-debug] EXPAND asm_inline depth={} file={} dis_len={} dis_has_gen={} text={:?}", d, self.file, disabled.len(), disabled.contains("GEN_BINARY_RMWcc"), &text[..text.len().min(100)]);
                    }
                    if let Some(ref params) = def.params {
                        // function-like: 需要后跟 (
                        let mut j = i;
                        while j < len && bytes[j].is_ascii_whitespace() {
                            j += 1;
                        }
                        if j < len && bytes[j] == b'(' {
                            j += 1;
                            self.expanded_macros.borrow_mut().insert(ident.to_string());
                            self.macro_expand_count += 1;
                            let raw_args = self.parse_macro_args(bytes, &mut j);
                            // 实参在宏体里的两种形态（C11 6.10.3.1/6.10.3.2）：
                            //   * `#param` / `##` 的操作数 —— 用**原始** token，不预展开；
                            //   * 普通位置 —— 用**已展开**的实参。
                            // 同一参数可以同时出现在两种位置（内核 `BUILD_BUG_ON` 的
                            // `condition` 既被 `#condition` 字符串化又要在断言里求值），
                            // 所以两份必须并存。旧实现「只要出现过 # 就整份用原始文本」
                            // 会把普通位置的嵌套宏交给「当前宏已涂蓝」的重扫，于是
                            // `BUILD_BUG_ON(...)` 原样留在预处理输出里，被当成函数调用发
                            // 出未定义引用。
                            let normal_params = self.find_normal_params(&def.body, params);
                            // 参数预展开：只展开「出现在普通位置」的参数（只被 # / ##
                            // 使用的参数预展开会白耗 `__COUNTER__`，标准也不要求）。
                            // 必须继承当前 disabled（涂蓝）集，否则 F(F(1))
                            // 这类嵌套会在参数预展开时丢掉外层禁令而无限递归。
                            let mut expanded_args: Vec<String> = Vec::with_capacity(raw_args.len());
                            for (idx, arg) in raw_args.iter().enumerate() {
                                if normal_params.contains(&idx) {
                                    expanded_args.push(self.expand_with_disabled(
                                        arg,
                                        disabled,
                                        LineMap::Scalar(map.line(nl)),
                                    ));
                                } else {
                                    expanded_args.push(arg.clone());
                                }
                            }
                            // 可变参数处理（原始形态与展开形态各拼一份）
                            let mut final_raw_args = raw_args.clone();
                            let mut final_args = expanded_args.clone();
                            if def.variadic {
                                // 最后一位是可变参数 (__VA_ARGS__ 或 GNU 命名)
                                let fixed = params.len().saturating_sub(1);
                                if raw_args.len() >= fixed {
                                    let mut normal =
                                        expanded_args[..fixed.min(expanded_args.len())].to_vec();
                                    let va_text = if raw_args.len() > fixed {
                                        raw_args[fixed..]
                                            .iter()
                                            .map(|a| {
                                                self.expand_with_disabled(
                                                    a,
                                                    disabled,
                                                    LineMap::Scalar(map.line(nl)),
                                                )
                                            })
                                            .collect::<Vec<_>>()
                                            .join(", ")
                                    } else {
                                        String::new()
                                    };
                                    normal.push(va_text);
                                    final_args = normal;
                                    let mut raw_normal =
                                        raw_args[..fixed.min(raw_args.len())].to_vec();
                                    raw_normal.push(if raw_args.len() > fixed {
                                        raw_args[fixed..].join(", ")
                                    } else {
                                        String::new()
                                    });
                                    final_raw_args = raw_normal;
                                }
                            }
                            if final_args.len() == params.len() {
                                if std::env::var("DCC_PP_DEBUG").is_ok()
                                    && (ident == "__GEN_RMWcc"
                                        || ident == "GEN_BINARY_RMWcc_6"
                                        || ident == "GEN_BINARY_RMWcc_5"
                                        || ident == "GEN_BINARY_RMWcc"
                                        || ident == "CONCATENATE"
                                        || ident == "__CONCATENATE")
                                {
                                    eprintln!("[pp-debug] CALL {:?} raw={} final={} params={} body_has_asm={} dis={:?} body={:?}", ident, raw_args.len(), final_args.len(), params.len(), def.body.contains("asm_inline"), disabled, &def.body[..def.body.len().min(110)]);
                                }
                                let substituted = self.substitute_params(
                                    &def.body,
                                    params,
                                    &final_raw_args,
                                    &final_args,
                                    def.variadic,
                                );
                                if std::env::var("DCC_PP_DEBUG").is_ok()
                                    && substituted.contains("asm_inline")
                                {
                                    eprintln!(
                                        "[pp-debug] SUBST {:?} -> {:?}",
                                        ident,
                                        &substituted[..substituted.len().min(250)]
                                    );
                                }
                                // 创建新禁用集 = 原禁用集 + 当前宏名
                                let mut new_disabled = disabled.clone();
                                new_disabled.insert(ident.to_string());
                                // 重新扫描替换结果
                                let rescanned = self.expand_with_disabled(
                                    &substituted,
                                    &new_disabled,
                                    LineMap::Scalar(map.line(nl)),
                                );
                                if std::env::var("DCC_PP_DEBUG").is_ok()
                                    && rescanned.contains("asm_inline")
                                {
                                    eprintln!(
                                        "[pp-debug] RESCAN_LEFTOVER {:?} -> {:?}",
                                        ident,
                                        &rescanned[..rescanned.len().min(250)]
                                    );
                                }
                                out.push_str(&rescanned);
                            } else if raw_args.len() == params.len() {
                                if std::env::var("DCC_PP_DEBUG").is_ok()
                                    && (ident == "__GEN_RMWcc"
                                        || ident == "GEN_BINARY_RMWcc_6"
                                        || ident == "GEN_BINARY_RMWcc_5"
                                        || ident == "GEN_BINARY_RMWcc"
                                        || ident == "CONCATENATE"
                                        || ident == "__CONCATENATE")
                                {
                                    eprintln!("[pp-debug] CALL-raw {:?} raw={} final={} params={} body_has_asm={} body={:?}", ident, raw_args.len(), final_args.len(), params.len(), def.body.contains("asm_inline"), &def.body[..def.body.len().min(110)]);
                                }
                                let substituted = self.substitute_params(
                                    &def.body,
                                    params,
                                    &raw_args,
                                    &raw_args,
                                    def.variadic,
                                );
                                let mut new_disabled = disabled.clone();
                                new_disabled.insert(ident.to_string());
                                let rescanned = self.expand_with_disabled(
                                    &substituted,
                                    &new_disabled,
                                    LineMap::Scalar(map.line(nl)),
                                );
                                out.push_str(&rescanned);
                            } else if ident == "va_start"
                                && raw_args.len() == 1
                                && params.len() == 2
                            {
                                // C23 va_start(ap) 允许在 2 参数定义下调用 (兼容旧 stdarg.h)。
                                // 补齐第二个参数为 "0"，对 __builtin_va_start 无影响。
                                let mut args = raw_args.clone();
                                args.push("0".to_string());
                                let substituted = self.substitute_params(
                                    &def.body,
                                    params,
                                    &args,
                                    &args,
                                    def.variadic,
                                );
                                let mut new_disabled = disabled.clone();
                                new_disabled.insert(ident.to_string());
                                let rescanned = self.expand_with_disabled(
                                    &substituted,
                                    &new_disabled,
                                    LineMap::Scalar(map.line(nl)),
                                );
                                out.push_str(&rescanned);
                            } else if params.is_empty() && raw_args.is_empty() {
                                // PREFETCH() 这类无参函数宏
                                let mut new_disabled = disabled.clone();
                                new_disabled.insert(ident.to_string());
                                let rescanned = self.expand_with_disabled(
                                    &def.body,
                                    &new_disabled,
                                    LineMap::Scalar(map.line(nl)),
                                );
                                out.push_str(&rescanned);
                            } else if raw_args.is_empty() && !params.is_empty() {
                                // GCC 扩展: __STRING() / FOO() 当宏期待 ≥1 实参却被空括号
                                // 调用时, 视为一个空实参。glibc 头文件 __ASMNAME2 链依赖此行为:
                                //   #define __STRING(x) #x
                                //   #define __ASMNAME2(prefix, cname) __STRING (prefix) cname
                                // 当 prefix 为空 (__USER_LABEL_PREFIX__="") 时, 替换体变成
                                //   __STRING () cname
                                // GCC 把 __STRING () 视为 __STRING(""), 生成 "" (空串字面量);
                                // dcc 旧实现因 parse_macro_args("()") 返回 [] 而落到 fallthrough
                                // 保留原标识符, 导致 __STRING 残留在预处理器输出里。
                                let empty_args: Vec<String> = vec![String::new(); params.len()];
                                let substituted = self.substitute_params(
                                    &def.body,
                                    params,
                                    &empty_args,
                                    &empty_args,
                                    def.variadic,
                                );
                                let mut new_disabled = disabled.clone();
                                new_disabled.insert(ident.to_string());
                                let rescanned = self.expand_with_disabled(
                                    &substituted,
                                    &new_disabled,
                                    LineMap::Scalar(map.line(nl)),
                                );
                                out.push_str(&rescanned);
                            } else {
                                // 实参数量与形参数量不匹配: ISO C 6.10.3p4
                                // 要求报错, GCC 输出
                                //   macro "M" requires 2 arguments, but only 1 given
                                //   macro "M" passed 3 arguments, but takes just 2
                                // 旧实现静默保留裸标识符, 使 va_start(ap) 这类
                                // 错误调用被静默吞掉 (对齐 GCC 行为改为硬错误)。
                                let n_params = if def.variadic {
                                    params.len().saturating_sub(1)
                                } else {
                                    params.len()
                                };
                                let msg = if raw_args.len() < n_params {
                                    format!(
                                        "macro \"{}\" requires {} arguments, but only {} given",
                                        ident,
                                        n_params,
                                        raw_args.len()
                                    )
                                } else {
                                    format!(
                                        "macro \"{}\" passed {} arguments, but takes just {}",
                                        ident,
                                        raw_args.len(),
                                        n_params
                                    )
                                };
                                self.diags.push(self.err_at("E0211", msg, map.line(nl)));
                                out.push_str(ident);
                            }
                            i = j;
                            // 替换列表末尾的宏名 + 输入流中的实参表要按一次
                            // 新调用重扫（见 absorb_trailing_macro_call）。
                            let absorbed = self.absorb_trailing_macro_call(
                                &mut out,
                                bytes,
                                &mut i,
                                disabled,
                                map.line(nl),
                            );
                            nl += absorbed;
                        } else {
                            out.push_str(ident);
                        }
                    } else {
                        self.expanded_macros.borrow_mut().insert(ident.to_string());
                        self.macro_expand_count += 1;
                        // 对象式宏的替换体也要执行 `##`（C11 6.10.3.3 对两类宏都适用；
                        // `##` 的操作数**不做**宏展开）。内核实例
                        // （drivers/usb/gadget/function/f_uac1.c）：
                        //   #define uac_format_type_i_discrete_descriptor \
                        //       uac_format_type_i_discrete_descriptor_##UAC_MAX_RATES
                        // 旧实现把 `##` 原样留在替换体里（E0004 expected identifier,
                        // got Hash）。handle_paste 给拼接结果加 \x01..\x02 保护标记，
                        // 这里没有后续参数替换，直接清掉。
                        let pasted_body;
                        let body: &str = if def.body.contains("##") {
                            pasted_body = self
                                .handle_paste(&def.body, &[], &[], false)
                                .replace(['\x01', '\x02'], "");
                            &pasted_body
                        } else {
                            &def.body
                        };
                        // object-like 别名后接 (args) 时须与替换体一起重扫描，
                        // 例如 #define DIV_ROUND_UP __KERNEL_DIV_ROUND_UP
                        // 但是只有当替换体本身是函数式宏名时才需要 tail_call
                        // 优化 (后跟 ( 能发走函数调用). 如果替换体仅是
                        // 普通别名 (如 stdbool.h 的 #define bool _Bool),
                        // 不应采用该优化: tail_call 会把整个剩余文本都
                        // 以 "bool" 处于 disabled 集的方式重扫描, 令后续
                        // 同一别名出现时不再展开, 例如
                        //   static char *f(bool (*cb)(int)) {}
                        //   static bool g(void) {}
                        // 第二个 static bool 会保留为 bool, 报 unknown type.
                        // 判定依据: def.body 为简单 identifier 标识时
                        // 才走 tail_call 优化.
                        let body_is_simple_ident = body
                            .chars()
                            .next()
                            .map(|c| c.is_ascii_alphabetic() || c == '_')
                            .unwrap_or(false)
                            && body.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
                        let mut new_disabled = disabled.clone();
                        new_disabled.insert(ident.to_string());
                        let mut j = i;
                        while j < len && bytes[j].is_ascii_whitespace() {
                            j += 1;
                        }
                        let tail_call = body_is_simple_ident && j < len && bytes[j] == b'(';
                        let rescanned = if tail_call {
                            // 只重扫描到本次调用的闭合括号, 避免把后续同
                            // 名标识符一起带进 disabled 集.
                            let mut k = j;
                            // 进入 ( 后逐字符计深度, 跳过本组 () 的全部内容.
                            //
                            // 必须跳过字符串/字符字面量里的括号：`#define F fprintf`
                            // 后跟 `("a (")` 时按字节数括号永远回不到 0（串里的 `(`
                            // 让 depth+1，行尾的 `)` 只回到 1），扫描于是越过本次调用
                            // 把后续源码一并吞进 `call_args`，那些行里的同名宏不再展开
                            // ⇒ 预处理输出残留裸 `F`。scripts/dtc 实测：
                            // `#define YYFPRINTF fprintf` + `("%s %s (", …)` 吞掉
                            // 下一行 `YYFPRINTF (yyo, ": ")`，链接期
                            // `undefined reference to YYFPRINTF`。
                            // 状态机与 [`Self::parse_macro_args`] 同口径；`'` 前紧邻
                            // 标识符字符时按 C++ 数字分隔符（`1'000`）处理，不当字面量起点。
                            if k < len && bytes[k] == b'(' {
                                let mut depth = 1i32;
                                let mut prev = 0u8;
                                k += 1;
                                while k < len && depth > 0 {
                                    let c = bytes[k];
                                    // 字符字面量与数字分隔符同用一个 `'`：只有当前一个
                                    // 有效字符不是标识符字符/`.` 时才是字面量起点。
                                    // 例外：`L`/`u`/`U` 前缀之后紧跟的 `'` 一定是字符
                                    // 字面量（`u'Ä'`）。前缀本身是标识符字符，必须单独
                                    // 认出来，否则多字节字符的**收尾**引号（前一个字节是
                                    // UTF-8 续字节，非标识符字符）会被当成新起点，一路吞
                                    // 到下一个引号，把后面的宏调用一起并进 call_args 并
                                    // 涂蓝（`drivers/platform/wmi/tests/string_kunit.c`
                                    // `cpu_to_le16(u'Ä'), cpu_to_le16(u'E')` 就因此把
                                    // 第二个调用留在输出里 → E1006）。
                                    let wide_prefix =
                                        (prev == b'u' || prev == b'U' || prev == b'L')
                                            && !(k >= 2
                                                && (bytes[k - 2].is_ascii_alphanumeric()
                                                    || bytes[k - 2] == b'_'
                                                    || bytes[k - 2] == b'.'));
                                    let is_quote = c == b'"'
                                        || (c == b'\''
                                            && (wide_prefix
                                                || !(prev.is_ascii_alphanumeric()
                                                    || prev == b'_'
                                                    || prev == b'.')));
                                    if is_quote {
                                        let quote = c;
                                        k += 1;
                                        while k < len {
                                            let d = bytes[k];
                                            if d == b'\\' {
                                                k = (k + 2).min(len);
                                                continue;
                                            }
                                            k += 1;
                                            if d == quote {
                                                break;
                                            }
                                        }
                                        prev = quote;
                                        continue;
                                    }
                                    if c == b'(' {
                                        depth += 1;
                                    } else if c == b')' {
                                        depth -= 1;
                                    }
                                    if !c.is_ascii_whitespace() {
                                        prev = c;
                                    }
                                    k += 1;
                                }
                            }
                            let call_args = unsafe { std::str::from_utf8_unchecked(&bytes[j..k]) };
                            let after_call = unsafe { std::str::from_utf8_unchecked(&bytes[k..]) };
                            if std::env::var("DCC_PP_DEBUG").is_ok()
                                && after_call.contains("asm_inline")
                            {
                                eprintln!("[pp-debug] TAILCALL_AFTER ident={} depth={} disabled={:?} after_hdr={:?}", ident, EXPAND_DEPTH.with(|c| c.get()), disabled, &after_call[..after_call.len().min(70)]);
                            }
                            // 对象式别名 A 的替换体若是另一个宏名 B，A(B 前面
                            // 禁令) 只应作用于 A 的替换体本身：`A(...)` 括号里
                            // 实参是**输入流**的一部分，其中的 A 仍可展开
                            // （C11 6.10.3.4 的重扫只对替换体涂蓝）。
                            // 旧实现把 {body}{call_args} 整段放进 new_disabled
                            // （含 A）重扫，于是
                            //   #define __hash_32 __hash_32_generic
                            //   __hash_32(y ^ __hash_32(x))
                            // 内层调用被涂蓝 ⇒ 输出残留裸 `__hash_32`
                            // ⇒ `fs/netfs/fscache_main.o` 链接期未定义引用；
                            // 同形的 `#define CC KVM_NESTED_VMENTER_...` 嵌套
                            // `CC(… CC(…) …)` 则把内层留成函数调用 `CC`
                            // （`arch/x86/kvm/vmx/nested.o`）。
                            // 只有 `#define F F` 这种替换体等于自身的情况必须
                            // 继续带 A 的禁令，否则会自递归。
                            let combine_disabled =
                                if body == ident { &new_disabled } else { disabled };
                            let head = self.expand_with_disabled(
                                &format!("{}{}", body, call_args),
                                combine_disabled,
                                LineMap::Scalar(map.line(nl)),
                            );
                            // 后续文本不带 disabled 集, 正常展开; 行号从当前
                            // 行继续 (Scalar 映射, 递归层级用不到物理表)
                            //
                            // **深度不进**：tail_call 是同一层的**顺序续接**，
                            // 不是嵌套。若让 `after_call` 在下一层深度上展开，
                            // 一个块里每遇到一个「简单标识符别名」宏就 +1；
                            // policydb.c 尾部有上百个这种调用，深度爬过 128 后
                            // 后续展开全部静默返回原文（见上面的 DEPTH_LIMIT 分支）。
                            // 实测后果：`instrumentation_begin()` 的参数 `__COUNTER__`
                            // 留在原地，`__ASM_BREF` 的 ## 把它拼成未定义符号
                            // `__COUNTER__b`，objtool 报
                            // `bad .discard.annotate_insn entry: 1 of type 3`。
                            let depth_now = EXPAND_DEPTH.with(|d| {
                                let v = d.get();
                                d.set(v.saturating_sub(1));
                                v
                            });
                            let tail =
                                self.expand_macros_map(after_call, LineMap::Scalar(map.line(nl)));
                            EXPAND_DEPTH.with(|d| d.set(depth_now));
                            format!("{}{}", head, tail)
                        } else {
                            self.expand_with_disabled(
                                body,
                                &new_disabled,
                                LineMap::Scalar(map.line(nl)),
                            )
                        };
                        out.push_str(&rescanned);
                        if tail_call {
                            i = len;
                        }
                    }
                } else {
                    out.push_str(ident);
                }
                continue;
            }
            if bytes[i] == b'\n' {
                nl += 1;
            }
            if bytes[i] < 128 {
                out.push(bytes[i] as char);
                i += 1;
            } else {
                // Non-ASCII: copy the full UTF-8 character
                let char_len = match bytes[i] {
                    0..=127 => 1,
                    192..=223 => 2,
                    224..=239 => 3,
                    240..=247 => 4,
                    _ => 1,
                };
                out.push_str(unsafe { std::str::from_utf8_unchecked(&bytes[i..i + char_len]) });
                i += char_len;
            }
        }
        let result = out.clone();
        self.expand_buf = out;
        result
    }

    /// 找出哪些参数在**普通位置**出现过（既不是 `#param` 的操作数，也不是 `##`
    /// 操作数）。
    ///
    /// 只有这些参数需要按标准预展开：`#`/`##` 用的那一份必须是原始 token，而
    /// 普通位置的嵌套宏必须现在就展开——等替换体重新扫描时，当前宏已经进了
    /// 禁用集（paint blue），嵌在里面的同名宏（`__BUILD_BUG_ON_NOT_POWER_OF_2`
    /// 里的 `BUILD_BUG_ON`）就再也不会展开。
    ///
    /// 旧实现用的是子串匹配（`body.contains("# param")`），既分不清
    /// 「只被 # 用」与「两种位置都用」，也分不清 `#` 与 `##`。这里改成先切 token
    /// 再判位置；字符串字面量整体算一个 token（里面的 `#` 不是字符串化算子）。
    fn find_normal_params(&self, body: &str, params: &[String]) -> Vec<usize> {
        let toks = Self::macro_body_tokens(body);
        let mut normal = vec![];
        for (idx, param) in params.iter().enumerate() {
            for (i, t) in toks.iter().enumerate() {
                if t != param {
                    continue;
                }
                let prev_hash = i > 0 && (toks[i - 1] == "#" || toks[i - 1] == "##");
                let next_paste = i + 1 < toks.len() && toks[i + 1] == "##";
                if !prev_hash && !next_paste {
                    normal.push(idx);
                    break;
                }
            }
        }
        normal
    }

    /// 把宏体切成 token（标识符/数字/字符串或字符字面量/`#`/`##`/其它单字符）。
    /// 只需要区分「`#` 算不算算子」，不需要完整的翻译阶段 3。
    fn macro_body_tokens(body: &str) -> Vec<String> {
        let b = body.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < b.len() {
            let c = b[i];
            if c.is_ascii_whitespace() {
                i += 1;
                continue;
            }
            if c == b'"' || c == b'\'' {
                let q = c;
                let start = i;
                i += 1;
                while i < b.len() {
                    if b[i] == b'\\' && i + 1 < b.len() {
                        i += 2;
                        continue;
                    }
                    if b[i] == q {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                out.push(body[start..i].to_string());
                continue;
            }
            if c == b'#' {
                if i + 1 < b.len() && b[i + 1] == b'#' {
                    out.push("##".to_string());
                    i += 2;
                } else {
                    out.push("#".to_string());
                    i += 1;
                }
                continue;
            }
            if c.is_ascii_alphanumeric() || c == b'_' {
                let start = i;
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
                out.push(body[start..i].to_string());
                continue;
            }
            out.push((c as char).to_string());
            i += 1;
        }
        out
    }

    fn parse_macro_args(&self, bytes: &[u8], pos: &mut usize) -> Vec<String> {
        // 实参按**字节**累积, 收尾时才做 UTF-8 解码。以前这里 `bytes[pos] as char`
        // 逐字节升格成 char 再拼进 String, 非 ASCII 字节会被重新编码成两个字节:
        // `cpu_to_le16(u'Ä')` 的实参 `u'Ä'`(5 字节) 变成 `u'Ã„'`(7 字节), 宏展开
        // 后 token 的 span.len 也跟着变成 7, 后续实参的解析据此越界, 整串
        // `cpu_to_le16(...)` 退化成未展开的 Call, 最终报
        // `error[E1006] global initializer ... not a supported constant expression`
        // (drivers/platform/wmi/tests/string_kunit.c)。
        fn arg_text(cur: &[u8]) -> String {
            String::from_utf8_lossy(cur).trim().to_string()
        }
        let mut args = vec![];
        let mut current: Vec<u8> = Vec::new();
        let mut depth = 1;
        let mut closed = false;
        let mut in_string = false;
        let mut in_char = false;
        let mut escape = false;
        while *pos < bytes.len() && depth > 0 {
            let c = bytes[*pos];
            if in_string {
                current.push(c);
                if escape {
                    escape = false;
                } else if c == b'\\' {
                    escape = true;
                } else if c == b'"' {
                    in_string = false;
                }
                *pos += 1;
                continue;
            }
            if in_char {
                current.push(c);
                if escape {
                    escape = false;
                } else if c == b'\\' {
                    escape = true;
                } else if c == b'\'' {
                    in_char = false;
                }
                *pos += 1;
                continue;
            }
            match c {
                b'"' => {
                    in_string = true;
                    current.push(c);
                },
                b'\'' => {
                    in_char = true;
                    current.push(c);
                },
                b'(' => {
                    depth += 1;
                    current.push(c);
                },
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        closed = true;
                        // FOO() → 零个实参；FOO(a,) → 最后空实参仍保留
                        let trimmed = arg_text(&current);
                        if !trimmed.is_empty() || !args.is_empty() {
                            args.push(trimmed);
                        }
                    } else {
                        current.push(c);
                    }
                },
                b',' if depth == 1 => {
                    args.push(arg_text(&current));
                    current.clear();
                },
                _ => current.push(c),
            }
            *pos += 1;
        }
        if !closed && !current.is_empty() {
            args.push(arg_text(&current));
        }
        args
    }

    fn substitute_params(
        &self,
        body: &str,
        params: &[String],
        raw_args: &[String],
        args: &[String],
        variadic: bool,
    ) -> String {
        // 空 __VA_ARGS__ 时移除 GCC 扩展 ", ## __VA_ARGS__"
        let mut body = body.to_string();
        if let Some(va_idx) = params.iter().position(|p| p == "__VA_ARGS__") {
            if args.get(va_idx).map(|s| s.is_empty()).unwrap_or(false) {
                for pat in &[
                    ", ## __VA_ARGS__",
                    ",## __VA_ARGS__",
                    ", ##__VA_ARGS__",
                    ",##__VA_ARGS__",
                ] {
                    body = body.replace(pat, "");
                }
            }
        }
        // __VA_OPT__(content) (C++20 / C23):
        // 仅当 __VA_ARGS__ 非空时展开为 content, 否则完全删除。
        // 该 token 只能出现在可变参数宏的宏体中 (C 标准 6.10.5/2),
        // 在普通宏或宏体外出现时, GCC/clang 保留为字面 token;
        // 这里我们采取相同策略 (普通宏或无 __VA_ARGS__ 时按字面 token 保留)。
        if body.contains("__VA_OPT__") {
            let va_empty = params
                .iter()
                .position(|p| p == "__VA_ARGS__")
                .and_then(|i| args.get(i))
                .map(|s| s.trim().is_empty())
                .unwrap_or(true);
            if params.iter().any(|p| p == "__VA_ARGS__") {
                body = Self::handle_va_opt(&body, va_empty);
            }
        }
        // `#` / `##` 用的是**原始**实参；若实参里带着涂蓝占位符（\x03<idx>\x03），
        // 必须先换回原拼写再交给这两步：C11 6.10.3.4 只禁止蓝 token 本身被替换，
        // 而 `L ## 蓝token` 拼出的**新 token** 仍可展开；字符串化也要的是原拼写。
        // 站点: 内核 minmax.h 的 `min(x,y)` 把（已被涂蓝的）`min` 传给
        // `__cmp(op,...)` 去 `__cmp_op_##op`，不先还原就拼成 `__cmp_op_\x030\x03`，
        // 最外层还原后得到 `__cmp_op_min` 却已错过展开时机。
        let raw_resolved: Vec<String> = if self.painted_tokens.is_empty() {
            raw_args.to_vec()
        } else {
            raw_args
                .iter()
                .map(|a| self.resolve_painted_arg(a))
                .collect()
        };
        // 第一步: 处理 # (字符串化) — 按标准用**原始**实参 token（stringify_arg 自己
        // 负责去掉多余空白）；必须在 ## 之前, 否则参数名被替换后 # 找不到模式
        let result = self.handle_stringify(&body, params, &raw_resolved);
        // 第二步: 处理 ## (令牌拼接) — 同样用**原始**实参 token
        let result = self.handle_paste(&result, params, &raw_resolved, variadic);
        // 第三步: 普通参数替换（单次扫描，实参视为不透明，避免 *d 被二次替换成 **d）
        let mut result = result;
        result = Self::replace_all_params(&result, params, args);
        // 清除 handle_paste 的保护标记 (\x01..\x02), 避免泄漏到输出
        result.replace(['\x01', '\x02'], "")
    }

    /// 把一段文本里的 paint-blue 占位符换回原拼写（供 `#` / `##` 使用）。
    fn resolve_painted_arg(&self, text: &str) -> String {
        match Self::replace_painted_placeholders(text, &self.painted_tokens) {
            Some(out) => out,
            None => text.to_string(),
        }
    }

    /// 处理 `__VA_OPT__(content)`: 若 `va_empty` 为真则整段移除,
    /// 否则替换为 `content` (内部参数已被 caller 替换, 这里只做块切除)。
    ///
    /// 配对规则: 在 `__VA_OPT__` 之后跳过空白, 匹配一个 `(` 并按括号
    /// 深度读到匹配的 `)`. 嵌套的 `__VA_OPT__` 会被递归处理 (按内→外
    /// 顺序), 因此最里层先被消解, 外层按当前 `va_empty` 决策。
    fn handle_va_opt(body: &str, va_empty: bool) -> String {
        let mut result = String::with_capacity(body.len());
        let bytes = body.as_bytes();
        let mut i = 0;
        // __VA_OPT__ 关键字长度为 10
        const KEYWORD: &[u8; 10] = b"__VA_OPT__";
        while i < bytes.len() {
            // 匹配 `__VA_OPT__` 关键字 (确认前后不是标识符字符)
            if i + KEYWORD.len() <= bytes.len()
                && &bytes[i..i + KEYWORD.len()] == KEYWORD
                && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
                && (i + KEYWORD.len() >= bytes.len()
                    || !(bytes[i + KEYWORD.len()].is_ascii_alphanumeric()
                        || bytes[i + KEYWORD.len()] == b'_'))
            {
                // 跳过空白
                let mut j = i + KEYWORD.len();
                while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'(' {
                    // 平衡括号读取 content 范围 [j+1, end)
                    let mut depth = 1usize;
                    let mut k = j + 1;
                    while k < bytes.len() && depth > 0 {
                        match bytes[k] {
                            b'(' => depth += 1,
                            b')' => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            },
                            _ => {},
                        }
                        k += 1;
                    }
                    if k >= bytes.len() {
                        // 没有匹配的 `)`, 视为普通 token, 透传
                        result.push_str("__VA_OPT__");
                        i += KEYWORD.len();
                        continue;
                    }
                    // 递归处理 content 内嵌的 __VA_OPT__
                    let content = std::str::from_utf8(&bytes[j + 1..k]).unwrap_or("");
                    let inner = Self::handle_va_opt(content, va_empty);
                    if va_empty {
                        // 删除整段, 同时消掉前面紧邻的单个空白字符
                        // (与 GCC 行为一致: __VA_OPT__ 视作不可见 token,
                        //  空参时连同其前的空格一起移除)
                        while result.ends_with(' ') || result.ends_with('\t') {
                            result.pop();
                        }
                        // 记录一个 "前面刚切了空白" 的标记, 避免连续切
                        // 多个 __VA_OPT__ 时把中间的 token 间隔也吃掉
                        // (本实现一次只切一个尾部空白, 多次切由循环保证)
                    } else {
                        result.push_str(&inner);
                    }
                    i = k + 1;
                    continue;
                }
            }
            // 字符串/字符字面量内 __VA_OPT__ 视为普通 token
            if bytes[i] == b'"' {
                result.push('"');
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    if bytes[i] == b'\\' && i + 1 < bytes.len() {
                        result.push(bytes[i] as char);
                        result.push(bytes[i + 1] as char);
                        i += 2;
                    } else {
                        result.push(bytes[i] as char);
                        i += 1;
                    }
                }
                if i < bytes.len() {
                    result.push('"');
                    i += 1;
                }
                continue;
            }
            if bytes[i] == b'\'' {
                result.push('\'');
                i += 1;
                while i < bytes.len() && bytes[i] != b'\'' {
                    if bytes[i] == b'\\' && i + 1 < bytes.len() {
                        result.push(bytes[i] as char);
                        result.push(bytes[i + 1] as char);
                        i += 2;
                    } else {
                        result.push(bytes[i] as char);
                        i += 1;
                    }
                }
                if i < bytes.len() {
                    result.push('\'');
                    i += 1;
                }
                continue;
            }
            // 普通字符透传
            result.push(bytes[i] as char);
            i += 1;
        }
        result
    }

    /// 一次扫描替换所有宏参数；写入的实参文本不再参与参数名匹配
    fn replace_all_params(text: &str, params: &[String], args: &[String]) -> String {
        if params.is_empty() {
            return text.to_string();
        }
        let mut result = String::with_capacity(text.len());
        let chars: Vec<char> = text.chars().collect();
        let len = chars.len();
        let mut i = 0;
        while i < len {
            if chars[i] == '\x01' {
                // paste 拼入的实参区域 (handle_paste 用 \x01..\x02 保护):
                // 整体透传, 其中的形参名不得二次替换 (如 entry->func 的 func)
                result.push(chars[i]);
                i += 1;
                while i < len && chars[i] != '\x02' {
                    result.push(chars[i]);
                    i += 1;
                }
                if i < len {
                    result.push('\x02');
                    i += 1;
                }
                continue;
            }
            if chars[i] == '"' {
                result.push('"');
                i += 1;
                while i < len && chars[i] != '"' {
                    if chars[i] == '\\' && i + 1 < len {
                        result.push(chars[i]);
                        i += 1;
                    }
                    result.push(chars[i]);
                    i += 1;
                }
                if i < len {
                    result.push('"');
                    i += 1;
                }
                continue;
            }
            if chars[i] == '\'' {
                result.push('\'');
                i += 1;
                while i < len && chars[i] != '\'' {
                    if chars[i] == '\\' && i + 1 < len {
                        result.push(chars[i]);
                        i += 1;
                    }
                    result.push(chars[i]);
                    i += 1;
                }
                if i < len {
                    result.push('\'');
                    i += 1;
                }
                continue;
            }
            if chars[i].is_alphabetic() || chars[i] == '_' {
                let start = i;
                while i < len && (chars[i].is_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                let ident: String = chars[start..i].iter().collect();

                // 宽/Unicode 字面量前缀: L'x'/L"x"/u'x'/U"x"/u8"x" 等
                // 前缀与引号之间不允许空白; 若匹配则整体输出, 不做参数替换
                if (ident == "L" || ident == "u" || ident == "U" || ident == "u8")
                    && i < len
                    && (chars[i] == '\'' || chars[i] == '"')
                {
                    let quote = chars[i];
                    result.push_str(&ident);
                    result.push(quote);
                    i += 1; // skip opening quote
                    while i < len && chars[i] != quote {
                        if chars[i] == '\\' && i + 1 < len {
                            result.push(chars[i]);
                            i += 1;
                        }
                        if chars[i] == '\n' {
                            break;
                        }
                        result.push(chars[i]);
                        i += 1;
                    }
                    if i < len && chars[i] == quote {
                        result.push(quote);
                        i += 1;
                    }
                    continue;
                }

                if let Some(idx) = params.iter().position(|p| p == &ident) {
                    if let Some(arg) = args.get(idx) {
                        result.push_str(arg);
                        continue;
                    }
                }
                result.push_str(&ident);
            } else {
                result.push(chars[i]);
                i += 1;
            }
        }
        result
    }

    /// ## 令牌拼接: 仅替换 ## 两侧的参数名后拼接（勿全局替换，否则会与后续
    /// substitute_params 二次替换把 `&di` 弄成 `&&di`）
    ///
    /// GNU 可变参数扩展: `,##X` 当 X 可变参数非空时 ## 无效果（仅移除 `##`）；
    /// 当 X 为空时移除 `,##X` 整段（含逗号）。
    fn handle_paste(
        &self,
        body: &str,
        params: &[String],
        args: &[String],
        variadic: bool,
    ) -> String {
        if !body.contains("##") {
            return body.to_string();
        }
        let variadic_param = if variadic { params.last() } else { None };
        let mut result = body.to_string();
        while let Some(pos) = Self::find_paste_op(&result) {
            let before = result[..pos].trim_end();
            let after = result[pos + 2..].trim_start();
            // 取 before 最后一个 token
            let left_start = before
                .rfind(|c: char| !c.is_alphanumeric() && c != '_')
                .map(|p| p + 1)
                .unwrap_or(0);
            let left = &before[left_start..];
            // 取 after 第一个 token
            let right_end = after
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(after.len());
            let right = &after[..right_end];
            // 若侧为宏参数名则换为实参，否则原样保留
            let left_sub = params
                .iter()
                .position(|p| p == left)
                .and_then(|i| args.get(i))
                .map(|s| s.as_str())
                .unwrap_or(left);
            let right_sub = params
                .iter()
                .position(|p| p == right)
                .and_then(|i| args.get(i))
                .map(|s| s.as_str())
                .unwrap_or(right);
            // GNU 可变参数 `,##X` 特殊处理:
            if let Some(vp) = variadic_param {
                if vp == right {
                    // right 是可变参数
                    if right_sub.trim().is_empty() {
                        // 空 variadic:
                        //  - 标准 C99: identifier##__VA_ARGS__ → 移除 ##__VA_ARGS__, 保留左 token
                        //  - GCC 扩展: ,##X → 移除 ,##X 整段 (含前导逗号)
                        // left 为空表示左 token 是标点 (rfind 当成分隔符),
                        // 此时检查前一个字符是否为 ','。
                        let prefix = if left.is_empty() {
                            let chars: Vec<char> = before.chars().collect();
                            if left_start > 0
                                && left_start - 1 < chars.len()
                                && chars[left_start - 1] == ','
                            {
                                &before[..left_start - 1]
                            } else {
                                &before[..left_start]
                            }
                        } else {
                            // left 是有效 token (如 __try_acquires), 保留
                            &before[..left_start + left.len()]
                        };
                        result = format!("{}{}", prefix, &after[right_end..]);
                        continue;
                    } else {
                        // 非空: 按 ## 语义拼接两侧 token (无空格)
                        // - ,##X: , 在 before[..left_start], 直接拼上 right_sub → ,X
                        // - identifier##__VA_ARGS__: left_sub + right_sub 无空格
                        // 拼接产物用 \x01..\x02 保护, 防止后续普通参数替换把
                        // 实参内同名标识符 (如 entry->func 中的 func) 二次替换
                        //
                        // **左侧是逗号 (GNU comma elision) 时绝不能粘贴也不要套保护标记**：
                        // `,##A` 非空时的语义就是「逗号 + A 原样展开」，而 A 的实参
                        // 可以是**多个逗号分隔的参数**。套上 \x01..\x02 会把它们包成
                        // 单个 token，调用点的实参切分只数得到 1 个 —— 实测
                        // `drivers/gpu/drm/nouveau/include/nvhw/drf.h` 的
                        // `DRF_TD_(X, ##A, DRF_TD_I, DRF_TD_N)` 因此报
                        // "DRF_TD_ requires 11 arguments, but only 3 given"，
                        // 连带 core507d.c / base507c.c / ovly827e.c / tegra 全部 E0006。
                        let left_is_comma = left.is_empty() && before.ends_with(',');
                        if left_is_comma {
                            // 逗号后原样插入 A，但仍要用保护标记围住——这段是
                            // **实参内容**，不能参与后续 replace_all_params：
                            // 宏体里的同名形参会把实参里的独立标识符也替换掉。
                            // 实测 mediatek `mtk_hdmi_common.c` 的
                            //   dev_err(hdmi->dev, "...", __func__, daifmt->fmt)
                            // 经 `_dev_err(dev, fmt, ...)` 展开后，`daifmt->fmt`
                            // fmt 被替换成格式串 → `daifmt->"%s: ..."`
                            // （E0004 expected identifier, got StringLit）。
                            result = format!(
                                "{}\x01{}\x02{}",
                                &before[..left_start],
                                right_sub,
                                &after[right_end..]
                            );
                        } else {
                            let pasted = format!("\x01{}{}\x02", left_sub, right_sub);
                            result = format!(
                                "{}{}{}",
                                &before[..left_start],
                                pasted,
                                &after[right_end..]
                            );
                        }
                        continue;
                    }
                }
            }
            let pasted = format!("\x01{}{}\x02", left_sub, right_sub);
            result = format!("{}{}{}", &before[..left_start], pasted, &after[right_end..]);
        }
        result
    }

    /// 找第一个**不在字符串/字符字面量内**的 `##`。
    ///
    /// 宏体是按文本处理的（`handle_paste` 不依赖 token 化），所以格式串里的
    /// `##`（如 `dev_dbg(dev, "## %s\n", ...)` 经 `dev_dbg` 的 `##__VA_ARGS__`
    /// 宏）会被误当成拼接运算符，把整个字面量拆碎
    /// （`sound/soc/codecs/tlv320aic31xx.c` 的 E0001 就是这么来的）。
    fn find_paste_op(s: &str) -> Option<usize> {
        let b = s.as_bytes();
        let mut i = 0usize;
        let mut quote: u8 = 0;
        while i < b.len() {
            let c = b[i];
            if quote != 0 {
                if c == b'\\' {
                    i += 2;
                    continue;
                }
                if c == quote {
                    quote = 0;
                }
                i += 1;
                continue;
            }
            match c {
                b'"' | b'\'' => {
                    quote = c;
                    i += 1;
                },
                b'#' if i + 1 < b.len() && b[i + 1] == b'#' => return Some(i),
                _ => i += 1,
            }
        }
        None
    }

    /// # 字符串化: # param → "param_value"
    ///
    /// 只在**代码位置**的 `#` 上生效。C11 6.10.3.2 规定 `#` 运算符只出现在替换
    /// 列表的顶层 token 位置，字符串/字符字面量里的 `#` 就是普通字符。旧实现按
    /// 纯文本搜 `# param`，连字面量里的也改：实测
    /// `drivers/iio/adc/ti-tsc2046.c:171`（上游笔误，本意是普通字面量）
    /// `.datasheet_name = "#name"` 被改成 `""TEMP0""`，整条 8 通道初始化列表
    /// 在列 285 处碎成 E0001/E0003/E0004 三十余条。
    ///
    /// 从左到右单趟扫描：字面量整段原样拷贝（含 `\\` 转义）、`##` 原样保留、
    /// 其余位置遇到 `#` 才尝试匹配参数名（跳过空白，要求词边界，最长匹配优先）。
    fn handle_stringify(&self, body: &str, params: &[String], args: &[String]) -> String {
        let bytes = body.as_bytes();
        let mut out: Vec<u8> = Vec::with_capacity(body.len());
        let mut i = 0usize;
        while i < bytes.len() {
            let c = bytes[i];
            // 1) 字符串/字符字面量: 整段原样拷贝, 内部一律不解释 `#`
            if c == b'"' || c == b'\'' {
                let quote = c;
                out.push(c);
                i += 1;
                while i < bytes.len() {
                    let d = bytes[i];
                    out.push(d);
                    i += 1;
                    if d == b'\\' {
                        if i < bytes.len() {
                            out.push(bytes[i]);
                            i += 1;
                        }
                        continue;
                    }
                    if d == quote {
                        break;
                    }
                }
                continue;
            }
            // 2) `##` 粘贴运算符: 不在这里处理
            if c == b'#' && i + 1 < bytes.len() && bytes[i + 1] == b'#' {
                out.extend_from_slice(b"##");
                i += 2;
                continue;
            }
            // 3) 代码位置的 `#`: 跳过空白后匹配参数名
            if c == b'#' {
                let mut j = i + 1;
                while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
                    j += 1;
                }
                let mut best: Option<(usize, usize)> = None; // (参数下标, 匹配结束位置)
                for (idx, param) in params.iter().enumerate() {
                    if idx >= args.len() {
                        continue;
                    }
                    let pb = param.as_bytes();
                    if j + pb.len() > bytes.len() || &bytes[j..j + pb.len()] != pb {
                        continue;
                    }
                    let end = j + pb.len();
                    // 词边界: 参数名后不能紧跟标识符字符 (`#class` 不得吞掉 `#class_shift`)
                    if end < bytes.len()
                        && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_')
                    {
                        continue;
                    }
                    // 降序长度优先, 与旧行为的“长参数名优先”一致
                    if best.is_none_or(|(_, bend)| end > bend) {
                        best = Some((idx, end));
                    }
                }
                if let Some((idx, end)) = best {
                    out.extend_from_slice(Self::stringify_arg(&args[idx]).as_bytes());
                    i = end;
                    continue;
                }
                out.push(b'#');
                i += 1;
                continue;
            }
            out.push(c);
            i += 1;
        }
        String::from_utf8(out)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
    }

    /// 将参数值转为字符串字面量 (换行/连续空白折叠为单空格，符合 C11 6.10.3.2p2)
    ///
    /// 只在**字符串字面量/字符常量内部**把 `"` 与 `\` 各自前置一个 `\`；
    /// 字面量外面的反斜杠保持原样 —— 内核 `.S` 里的 GAS 参数引用（`\reg`）
    /// 经 `__stringify` 后必须仍是单反斜杠。
    ///
    /// `include/drm/drm_print.h` 的 `drm_WARN_ON()` 用
    /// `"drm_WARN_ON(" __stringify(x) ")"` 打印条件，而 `x` 展开后带着
    /// `BUILD_BUG_ON_ZERO(...)` 的消息字符串。只给 `"` 补 `\`、不给 `\` 双写，
    /// 会把内层已经转义好的 `\"` 变成 `\\"`；重新词法分析时那个 `"` 提前
    /// 闭合字符串，剩下的 `is true\"` 变成游离 token（`\` 记 Invalid），于是
    /// 紧随其后的函数定义报出一串 E0001/E0006（`intel_cdclk.c` 43 条）。
    fn stringify_arg(arg: &str) -> String {
        let collapsed: String = arg.split_whitespace().collect::<Vec<_>>().join(" ");
        let chars: Vec<char> = collapsed.chars().collect();
        let mut out = String::with_capacity(collapsed.len() + 2);
        out.push('"');
        let mut in_str = false;
        let mut in_chr = false;
        let mut i = 0;
        while i < chars.len() {
            let ch = chars[i];
            if in_str {
                match ch {
                    '\\' => {
                        // 字面量里的转义对 `\X`: 反斜杠双写, 引号再前置一个反斜杠
                        out.push_str("\\\\");
                        if i + 1 < chars.len() {
                            let next = chars[i + 1];
                            if next == '"' {
                                out.push_str("\\\"");
                            } else {
                                out.push(next);
                            }
                            i += 1;
                        }
                    },
                    '"' => {
                        out.push_str("\\\"");
                        in_str = false;
                    },
                    _ => out.push(ch),
                }
            } else if in_chr {
                match ch {
                    '\\' => {
                        out.push_str("\\\\");
                        if i + 1 < chars.len() {
                            out.push(chars[i + 1]);
                            i += 1;
                        }
                    },
                    // GCC 对字符常量只双写 `\`, 不转义 `'`
                    '\'' => {
                        out.push('\'');
                        in_chr = false;
                    },
                    _ => out.push(ch),
                }
            } else {
                match ch {
                    '"' => {
                        in_str = true;
                        out.push_str("\\\"");
                    },
                    '\'' => {
                        in_chr = true;
                        out.push('\'');
                    },
                    _ => out.push(ch),
                }
            }
            i += 1;
        }
        out.push('"');
        out
    }

    /// 替换文本中的独立标识符（跳过字符串/字符常量，避免 ENTRY 类宏破坏字面量）
    fn replace_ident(text: &str, from: &str, to: &str) -> String {
        let mut result = String::with_capacity(text.len());
        let chars: Vec<char> = text.chars().collect();
        let len = chars.len();
        let mut i = 0;
        while i < len {
            // 跳过字符串字面量
            if chars[i] == '"' {
                result.push('"');
                i += 1;
                while i < len && chars[i] != '"' {
                    if chars[i] == '\\' && i + 1 < len {
                        result.push(chars[i]);
                        i += 1;
                    }
                    result.push(chars[i]);
                    i += 1;
                }
                if i < len {
                    result.push('"');
                    i += 1;
                }
                continue;
            }
            // 跳过字符常量
            if chars[i] == '\'' {
                result.push('\'');
                i += 1;
                while i < len && chars[i] != '\'' {
                    if chars[i] == '\\' && i + 1 < len {
                        result.push(chars[i]);
                        i += 1;
                    }
                    result.push(chars[i]);
                    i += 1;
                }
                if i < len {
                    result.push('\'');
                    i += 1;
                }
                continue;
            }
            if chars[i].is_alphabetic() || chars[i] == '_' {
                let start = i;
                while i < len && (chars[i].is_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                let ident: String = chars[start..i].iter().collect();
                if ident == from {
                    result.push_str(to);
                } else {
                    result.push_str(&ident);
                }
            } else {
                result.push(chars[i]);
                i += 1;
            }
        }
        result
    }

    // 常量表达式求值 (用于 #if)
    fn eval_const_expr(&mut self, expr: &str) -> bool {
        let expr = expr.trim();
        // 处理 defined(X) 和 defined X
        let expr = self.replace_defined(expr);
        // 处理 __has_include/__has_attribute/__has_builtin/__has_feature
        let expr = self.replace_has_macros(&expr);
        // 替换已知宏
        let expr = self.expand_macros(&expr, &[self.cur_line]);
        // 处理 sizeof(type)/__alignof__(type)/__builtin_offsetof(type,member)
        let expr = self.replace_sizeof_alignof_offsetof(&expr);
        // 宏展开后去除残留注释 (内核宏体可能含注释)
        let expr = Self::strip_comments(&expr);
        // 简单求值: 非零 = true
        self.eval_int_expr(&expr) != 0
    }

    fn replace_defined(&self, expr: &str) -> String {
        let mut result = expr.to_string();
        // defined(NAME) or defined NAME
        while let Some(pos) = result.find("defined") {
            // 确保 defined 不在标识符中间
            if pos > 0 {
                let prev = result.as_bytes()[pos - 1];
                if prev.is_ascii_alphanumeric() || prev == b'_' {
                    break;
                }
            }
            let after = &result[pos + 7..];
            let after = after.trim_start();
            if after.starts_with('(') {
                let end = after.find(')').unwrap_or(0);
                let name = after[1..end].trim();
                self.note_identity_read(name);
                let val = if self.macros.contains_key(name) { "1" } else { "0" };
                result = format!("{}{}{}", &result[..pos], val, &after[end + 1..]);
            } else {
                let name_end = after
                    .find(|c: char| !c.is_alphanumeric() && c != '_')
                    .unwrap_or(after.len());
                let name = &after[..name_end];
                self.note_identity_read(name);
                let val = if self.macros.contains_key(name) { "1" } else { "0" };
                result = format!("{}{}{}", &result[..pos], val, &after[name_end..]);
            }
        }
        result
    }

    /// 替换 sizeof(type)/__alignof__(type)/__builtin_offsetof(type,member) 为数值
    /// 用于 #if 表达式求值。仅支持基本类型和简单指针。
    fn replace_sizeof_alignof_offsetof(&self, expr: &str) -> String {
        let mut result = expr.to_string();
        result = self.replace_sizeof(&result);
        result = self.replace_alignof(&result);
        result = self.replace_offsetof(&result);
        result
    }

    /// 计算基本类型的大小 (字节)，返回 None 表示无法确定
    fn type_size(&self, type_name: &str) -> Option<usize> {
        let t = type_name.trim();
        // 移除 const/volatile 限定符
        let t = t.replace("const ", "").replace("volatile ", "");
        let t = t.replace("_Atomic ", "").replace("restrict ", "");
        let t = t.trim();

        // 指针类型: 从 Target 获取
        if t.ends_with('*') {
            return Some(self.target_ptr_size as usize);
        }

        // 数组类型: 解析 T[N] 形式
        if let Some(bracket_pos) = t.find('[') {
            let elem_ty = t[..bracket_pos].trim();
            let array_part = &t[bracket_pos + 1..];
            if let Some(end_bracket) = array_part.find(']') {
                let count_str = array_part[..end_bracket].trim();
                if let Ok(count) = count_str.parse::<usize>() {
                    if let Some(elem_size) = self.type_size(elem_ty) {
                        return Some(elem_size * count);
                    }
                }
            }
            return None;
        }

        // 检查 struct/union 大小表
        if t.starts_with("struct ") || t.starts_with("union ") {
            if let Some(&size) = self.struct_sizes.get(t) {
                return Some(size);
            }
            // 未定义的结构体，返回 None
            return None;
        }

        // 检查 enum (等同于 int)
        if t.starts_with("enum ") {
            return Some(self.target_int_size as usize);
        }

        // 检查 typedef 映射表 (递归解析，限制深度防止循环)
        if let Some(resolved) = self.resolve_typedef(t, 0) {
            if resolved != t {
                return self.type_size(&resolved);
            }
        }

        // 基础类型匹配
        let size = match t {
            "void" => 0,
            "char" | "signed char" | "unsigned char" | "_Bool" | "bool" => 1,
            "short" | "short int" | "signed short" | "unsigned short" | "short unsigned"
            | "int16_t" | "uint16_t" => 2,
            "int" | "signed int" | "unsigned int" | "unsigned" | "signed" | "int32_t"
            | "uint32_t" | "float" | "wchar_t" => self.target_int_size as usize,
            "long" | "long int" | "signed long" | "unsigned long" | "long unsigned" => {
                self.target_long_size as usize
            },
            "long long" | "long long int" | "signed long long" | "unsigned long long"
            | "long long unsigned" => self.target_llong_size as usize,
            "double" => 8,
            "long double" => 16,
            "__int128" | "unsigned __int128" => 16,
            "int64_t" | "uint64_t" | "size_t" | "ptrdiff_t" | "intptr_t" | "uintptr_t" => {
                self.target_long_size as usize
            },
            "int8_t" | "uint8_t" => 1,
            // 未知类型: 返回 None 而非默认值
            _ => return None,
        };
        Some(size)
    }

    /// 解析 typedef 链，返回基础类型名。depth 防止循环。
    fn resolve_typedef(&self, name: &str, depth: usize) -> Option<String> {
        if depth > 16 {
            return None; // 防止循环 typedef
        }
        if let Some(base) = self.typedef_map.get(name) {
            // 递归解析
            if let Some(resolved) = self.resolve_typedef(base, depth + 1) {
                return Some(resolved);
            }
            return Some(base.clone());
        }
        None
    }

    /// 计算基本类型的对齐，返回 None 表示无法确定
    fn type_align(&self, type_name: &str) -> Option<usize> {
        let t = type_name.trim();
        let t = t.replace("const ", "").replace("volatile ", "");
        let t = t.replace("_Atomic ", "").replace("restrict ", "");
        let t = t.trim();

        // 指针类型对齐
        if t.ends_with('*') {
            return Some(self.target_ptr_align as usize);
        }

        // 数组类型: 元素对齐
        if let Some(bracket_pos) = t.find('[') {
            let elem_ty = t[..bracket_pos].trim();
            return self.type_align(elem_ty);
        }

        // struct/union 对齐
        if t.starts_with("struct ") || t.starts_with("union ") {
            if let Some(&align) = self.struct_aligns.get(t) {
                return Some(align);
            }
            return None;
        }

        // enum 对齐 = int 对齐
        if t.starts_with("enum ") {
            return Some(self.target_int_align as usize);
        }

        // typedef 解析
        if let Some(resolved) = self.resolve_typedef(t, 0) {
            if resolved != t {
                return self.type_align(&resolved);
            }
        }

        // 基础类型对齐
        let align = match t {
            "char" | "signed char" | "unsigned char" | "_Bool" | "bool" | "void" => 1,
            "short" | "short int" | "signed short" | "unsigned short" | "short unsigned"
            | "int16_t" | "uint16_t" => 2,
            "int" | "signed int" | "unsigned int" | "unsigned" | "signed" | "int32_t"
            | "uint32_t" | "float" | "wchar_t" => self.target_int_align as usize,
            "long" | "long int" | "signed long" | "unsigned long" | "long unsigned" => {
                self.target_long_align as usize
            },
            "long long" | "long long int" | "signed long long" | "unsigned long long"
            | "long long unsigned" | "int64_t" | "uint64_t" => self.target_llong_align as usize,
            "double" => self.target_double_align as usize,
            "long double" => self.target_long_double_align as usize,
            "__int128" | "unsigned __int128" => 16,
            "size_t" | "ptrdiff_t" | "intptr_t" | "uintptr_t" => self.target_long_align as usize,
            "int8_t" | "uint8_t" => 1,
            _ => return None,
        };
        Some(align)
    }

    /// 替换 sizeof(type) 为数值
    fn replace_sizeof(&self, expr: &str) -> String {
        let mut result = expr.to_string();
        let mut search_from = 0;
        while let Some(rel) = result[search_from..].find("sizeof") {
            let pos = search_from + rel;
            if pos > 0 {
                let prev = result.as_bytes()[pos - 1];
                if prev.is_ascii_alphanumeric() || prev == b'_' {
                    search_from = pos + 6;
                    continue;
                }
            }
            let after = &result[pos + 6..];
            let after = after.trim_start();
            if after.starts_with('(') {
                let mut depth = 1;
                let mut end = 1;
                let chars: Vec<char> = after.chars().collect();
                while end < chars.len() && depth > 0 {
                    if chars[end] == '(' {
                        depth += 1;
                    } else if chars[end] == ')' {
                        depth -= 1;
                    }
                    end += 1;
                }
                if depth == 0 {
                    let type_name = &after[1..end - 1];
                    // 使用实例方法，处理 Option 返回值
                    if let Some(size) = self.type_size(type_name) {
                        result = format!("{}{}{}", &result[..pos], size, &after[end..]);
                        search_from = pos;
                    } else {
                        // 无法确定类型大小，保留原表达式
                        // 后续 parser 阶段的 const_eval 会尝试再次求值
                        search_from = pos + 6;
                    }
                } else {
                    search_from = pos + 6;
                }
            } else {
                search_from = pos + 6;
            }
        }
        result
    }

    /// 替换 __alignof__(type) 为数值
    fn replace_alignof(&self, expr: &str) -> String {
        let mut result = expr.to_string();
        for keyword in &["__alignof__", "_Alignof", "__alignof"] {
            let kw_len = keyword.len();
            let mut search_from = 0;
            while let Some(rel) = result[search_from..].find(keyword) {
                let pos = search_from + rel;
                if pos > 0 {
                    let prev = result.as_bytes()[pos - 1];
                    if prev.is_ascii_alphanumeric() || prev == b'_' {
                        search_from = pos + kw_len;
                        continue;
                    }
                }
                let after = &result[pos + kw_len..];
                let after = after.trim_start();
                if after.starts_with('(') {
                    let mut depth = 1;
                    let mut end = 1;
                    let chars: Vec<char> = after.chars().collect();
                    while end < chars.len() && depth > 0 {
                        if chars[end] == '(' {
                            depth += 1;
                        } else if chars[end] == ')' {
                            depth -= 1;
                        }
                        end += 1;
                    }
                    if depth == 0 {
                        let type_name = &after[1..end - 1];
                        // 使用实例方法，处理 Option 返回值
                        if let Some(align) = self.type_align(type_name) {
                            result = format!("{}{}{}", &result[..pos], align, &after[end..]);
                            search_from = pos;
                        } else {
                            // 无法确定类型对齐，保留原表达式
                            search_from = pos + kw_len;
                        }
                    } else {
                        search_from = pos + kw_len;
                    }
                } else {
                    search_from = pos + kw_len;
                }
            }
        }
        result
    }

    /// 替换 __builtin_offsetof(type, member) 为数值
    /// 如果无法计算偏移量，保留原表达式供 parser 的 const_eval 处理
    fn replace_offsetof(&self, expr: &str) -> String {
        let mut result = expr.to_string();
        let mut search_from = 0;
        while let Some(rel) = result[search_from..].find("__builtin_offsetof") {
            let pos = search_from + rel;
            if pos > 0 {
                let prev = result.as_bytes()[pos - 1];
                if prev.is_ascii_alphanumeric() || prev == b'_' {
                    search_from = pos + 18;
                    continue;
                }
            }
            let after = &result[pos + 18..]; // "__builtin_offsetof" is 18 chars
            let after = after.trim_start();
            if after.starts_with('(') {
                let mut depth = 1;
                let mut end = 1;
                let chars: Vec<char> = after.chars().collect();
                while end < chars.len() && depth > 0 {
                    if chars[end] == '(' {
                        depth += 1;
                    } else if chars[end] == ')' {
                        depth -= 1;
                    }
                    end += 1;
                }
                if depth == 0 {
                    let args_str = &after[1..end - 1];
                    // 解析 type 和 member
                    if let Some(offset) = self.calc_offsetof(args_str) {
                        result = format!("{}{}{}", &result[..pos], offset, &after[end..]);
                        search_from = pos;
                    } else {
                        // 无法计算偏移，保留原表达式
                        // parser 的 const_eval 会尝试再次求值
                        search_from = pos + 18;
                    }
                } else {
                    search_from = pos + 18;
                }
            } else {
                search_from = pos + 18;
            }
        }
        result
    }

    /// 计算 __builtin_offsetof 的参数，返回偏移量
    /// 参数格式: "type, member" 或 "type, member.submember"
    fn calc_offsetof(&self, args: &str) -> Option<i64> {
        // 分割 type 和 member (注意逗号可能在嵌套括号内)
        let args = args.trim();
        let mut depth = 0;
        let mut comma_pos = None;
        for (i, c) in args.chars().enumerate() {
            match c {
                '(' | '<' | '[' => depth += 1,
                ')' | '>' | ']' => depth -= 1,
                ',' if depth == 0 => {
                    comma_pos = Some(i);
                    break;
                },
                _ => {},
            }
        }

        let comma_pos = comma_pos?;
        let type_name = args[..comma_pos].trim();
        let member_path = args[comma_pos + 1..].trim();

        // 查找结构体偏移信息
        // 目前我们只支持已记录在 struct_sizes 中的结构体
        // 更完整的实现需要解析结构体定义并计算字段偏移

        // 检查是否是已知的结构体
        let struct_key = if type_name.starts_with("struct ") || type_name.starts_with("union ") {
            type_name.to_string()
        } else {
            format!("struct {}", type_name)
        };

        // 如果我们有结构体的大小信息，尝试计算偏移
        // 这需要 struct_field_offsets 表，目前简化处理
        if self.struct_sizes.contains_key(&struct_key) {
            // TODO: 实现完整的字段偏移计算
            // 目前对于已知结构体，如果成员是第一个字段，返回 0
            // 否则返回 None 让 const_eval 处理
            if !member_path.contains('.') {
                // 简单情况：单级成员访问
                // 如果没有字段偏移表，我们无法准确计算
                return None;
            }
        }

        None
    }

    fn eval_int_expr(&mut self, expr: &str) -> i64 {
        let expr = expr.trim();
        // 【短路】先按顶层连接符切一刀，被跳过的那一侧**完全不求值**（见
        // [`Self::eval_lazy_top`] 的头注）。切不开时下面这条路径与历史行为逐字相同。
        if let Some(v) = self.eval_lazy_top(expr) {
            return v;
        }
        // 替换未知标识符为 0，可能发出 -Wundef 警告
        let expr = self.replace_unknown_idents(expr);
        // 递归下降求值
        let mut pos = 0;
        let bytes = expr.as_bytes();

        // 调用方只做 `!= 0` 判定，所以这里把位模式截回 i64 无影响。
        Self::parse_ternary(bytes, &mut pos).to_i64()
    }

    /// 在**顶层**（括号深度 0、不在字符/字符串字面量里）按 C 的结合强度从最松的开始
    /// 找 `,` → `?:` → `||` → `&&`，找到一个就把式子拆成两逐半求值，并且**短路**：
    /// `A || B` 在 A 非零时不算 B，`A && B` 在 A 为零时不算 B，
    /// `C ? A : B` 只算 `C` 选中那一支。
    ///
    /// 为什么必须短路而不是整式一次评完：`-Wundef` 只该警告「真正被读到」的未定义
    /// 宏，而原先 `replace_unknown_idents` 先把**整行**里的未知标识符一律换成 `0`
    /// 并逐个警告，然后才求值 —— 于是永远读不到的那一侧也刷了警告。实测
    /// （localmodconfig 全树 2 536 条 `W0202: "__GLIBC__"`，gcc 同旗标 0 条）就来自
    /// 这两个形状：
    /// ```c
    /// /* include/uapi/linux/stat.h:7 —— __KERNEL__ 已在命令行定义 */
    /// #if defined(__KERNEL__) || !defined(__GLIBC__) || (__GLIBC__ < 2)
    /// /* include/uapi/linux/coda.h:100 —— 前半截已为真 */
    /// #if !defined(_UQUAD_T_) && (!defined(__GLIBC__) || __GLIBC__ < 2)
    /// ```
    /// 只在顶层切。`?:` 也必须切，否则内核里那一族字节序判据全线误报（实测
    /// localmodconfig 全树 656 条，gcc 同旗标 0 条）：
    /// ```c
    /// /* include/uapi/sound/asound.h:561 —— cond 为假，`==` 那一支根本不该被读到 */
    /// #if defined(__BYTE_ORDER) ? __BYTE_ORDER == __BIG_ENDIAN : defined(__BIG_ENDIAN)
    /// ```
    /// 切点顺序按结合强度排：`?:` 比 `||`/`&&` 松、比 `,` 紧，所以
    /// `A || B ? C : D` 会在 `?` 处切成 `cond = A || B`（cond 内部再递归走 `||` 那
    /// 条），而不是先在 `||` 处切错结合。GNU 的 `C ?: D`（省略中间目）不在这里处理，
    /// 直接回落整行路径，保持历史取值不变。
    fn eval_lazy_top(&mut self, s: &str) -> Option<i64> {
        // 整式被一尾括号包住时先把这层括号摘掉再看能不能切：
        // `!defined(_UQUAD_T_) && (!defined(__GLIBC__) || __GLIBC__ < 2)` 的后半截坐在括号里，
        // 不摘就切不到那个 `||`，而 gcc 在括号内一样短路（实测本形 gcc 不警告）。
        let mut s = s;
        loop {
            let t = s.trim();
            if t.len() < 2 || !t.starts_with('(') || !t.ends_with(')') {
                break;
            }
            // 必须确认开头的 `(` 的配对 `)` 就是最后一字符，否则 `(a) || (b)` 会被错剔。
            let bytes = t.as_bytes();
            let mut d = 0_i32;
            let mut closed_at_end = false;
            for (i, ch) in bytes.iter().enumerate() {
                match ch {
                    b'(' => d += 1,
                    b')' => {
                        d -= 1;
                        if d == 0 {
                            closed_at_end = i == bytes.len() - 1;
                            break;
                        }
                    },
                    _ => {},
                }
            }
            if !closed_at_end {
                break;
            }
            s = &t[1..t.len() - 1];
        }
        let b = s.as_bytes();
        let mut depth = 0_i32;
        let mut i = 0_usize;
        let mut q_at: Option<usize> = None;
        let mut comma_at: Option<usize> = None;
        let mut or_at: Option<usize> = None;
        let mut and_at: Option<usize> = None;
        while i < b.len() {
            match b[i] {
                b'(' => depth += 1,
                b')' => depth -= 1,
                b'\'' => {
                    i += 1;
                    while i < b.len() && b[i] != b'\'' {
                        if b[i] == b'\\' {
                            i += 1;
                        }
                        i += 1;
                    }
                },
                b'"' => {
                    i += 1;
                    while i < b.len() && b[i] != b'"' {
                        if b[i] == b'\\' {
                            i += 1;
                        }
                        i += 1;
                    }
                },
                b'?' if depth == 0 => {
                    if q_at.is_none() {
                        q_at = Some(i);
                    }
                },
                b',' if depth == 0 => {
                    if comma_at.is_none() {
                        comma_at = Some(i);
                    }
                },
                b'|' if depth == 0 && i + 1 < b.len() && b[i + 1] == b'|' => {
                    if or_at.is_none() {
                        or_at = Some(i);
                    }
                    i += 1;
                },
                b'&' if depth == 0 && i + 1 < b.len() && b[i + 1] == b'&' => {
                    if and_at.is_none() {
                        and_at = Some(i);
                    }
                    i += 1;
                },
                _ => {},
            }
            i += 1;
        }
        // 优先级：逗号比 `?:` 松，`?:` 比 `||` 松，`||` 比 `&&` 松 —— 必须先在**最松**
        // 那个切。
        if let Some(p) = comma_at {
            let lv = self.eval_int_expr(&s[..p]);
            let _ = lv;
            return Some(self.eval_int_expr(s[p + 1..].trim()));
        }
        if let Some(q) = q_at {
            // 找与这个 `?` 配对的 `:`：嵌套的 `?`/`:` 用计数抵消，括号/字面量内部的
            // 一律不看（深度 != 0）。
            let mut nest = 1_usize;
            let mut d2 = 0_i32;
            let mut j = q + 1;
            let mut col_at: Option<usize> = None;
            while j < b.len() {
                match b[j] {
                    b'(' => d2 += 1,
                    b')' => d2 -= 1,
                    b'\'' => {
                        j += 1;
                        while j < b.len() && b[j] != b'\'' {
                            if b[j] == b'\\' {
                                j += 1;
                            }
                            j += 1;
                        }
                    },
                    b'"' => {
                        j += 1;
                        while j < b.len() && b[j] != b'"' {
                            if b[j] == b'\\' {
                                j += 1;
                            }
                            j += 1;
                        }
                    },
                    b'?' if d2 == 0 => nest += 1,
                    b':' if d2 == 0 => {
                        nest -= 1;
                        if nest == 0 {
                            col_at = Some(j);
                            break;
                        }
                    },
                    _ => {},
                }
                j += 1;
            }
            let Some(c) = col_at else {
                // `?:` 配不上对：这行本来就读不通，留给整行路径按历史行为处理。
                return None;
            };
            let then_txt = s[q + 1..c].trim();
            if then_txt.is_empty() {
                // GNU `C ?: D`，取值等价于 `C || D`；这里不展开，回落整行路径。
                return None;
            }
            let cond = self.eval_int_expr(&s[..q]);
            return Some(if cond != 0 {
                self.eval_int_expr(then_txt)
            } else {
                self.eval_int_expr(s[c + 1..].trim())
            });
        }
        if let Some(p) = or_at {
            let lv = self.eval_int_expr(&s[..p]);
            return Some(if lv != 0 {
                1
            } else {
                self.eval_int_expr(s[p + 2..].trim())
            });
        }
        if let Some(p) = and_at {
            let lv = self.eval_int_expr(&s[..p]);
            return Some(if lv == 0 {
                0
            } else {
                self.eval_int_expr(s[p + 2..].trim())
            });
        }
        None
    }

    fn replace_unknown_idents(&mut self, expr: &str) -> String {
        let mut result = String::new();
        let chars: Vec<char> = expr.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            // 宽字符常量 L'...': 保留给 parse_number 处理
            if chars[i] == 'L' && i + 1 < chars.len() && chars[i + 1] == '\'' {
                result.push('L');
                i += 1;
                result.push('\'');
                i += 1;
                while i < chars.len() && chars[i] != '\'' {
                    if chars[i] == '\\' && i + 1 < chars.len() {
                        result.push(chars[i]);
                        i += 1;
                    }
                    result.push(chars[i]);
                    i += 1;
                }
                if i < chars.len() {
                    result.push('\'');
                    i += 1;
                }
                continue;
            }
            // 字符常量: 直接保留给 parse_number 处理
            if chars[i] == '\'' {
                result.push('\'');
                i += 1;
                while i < chars.len() && chars[i] != '\'' {
                    if chars[i] == '\\' && i + 1 < chars.len() {
                        result.push(chars[i]);
                        i += 1;
                    }
                    result.push(chars[i]);
                    i += 1;
                }
                if i < chars.len() {
                    result.push('\'');
                    i += 1;
                }
                continue;
            }
            // 数字字面量（含 0x/0b 与数字分隔符）须整段保留，
            // 否则 0x41 会被拆成 '0' + 标识符 x41 → 变成 00
            if chars[i].is_ascii_digit() {
                let start = i;
                i += 1;
                if start + 1 < chars.len()
                    && chars[start] == '0'
                    && (chars[start + 1] == 'x'
                        || chars[start + 1] == 'X'
                        || chars[start + 1] == 'b'
                        || chars[start + 1] == 'B')
                {
                    i += 1; // 吃掉 x/X/b/B
                    while i < chars.len() && (chars[i].is_ascii_hexdigit() || chars[i] == '\'') {
                        i += 1;
                    }
                } else {
                    while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '\'') {
                        i += 1;
                    }
                }
                // 保留整型后缀 U/L/ull 等
                while i < chars.len()
                    && (chars[i] == 'u' || chars[i] == 'U' || chars[i] == 'l' || chars[i] == 'L')
                {
                    i += 1;
                }
                // C23 位精确整型常量后缀 wb / uwb (`123wb`, `123uwb`)
                if i < chars.len()
                    && (chars[i] == 'w' || chars[i] == 'W')
                    && i + 1 < chars.len()
                    && (chars[i + 1] == 'b' || chars[i + 1] == 'B')
                {
                    i += 2;
                }
                result.extend(chars[start..i].iter().copied());
                continue;
            }
            if chars[i].is_alphabetic() || chars[i] == '_' {
                let start = i;
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                let ident: String = chars[start..i].iter().collect();
                match ident.as_str() {
                    "defined" | "true" => result.push('1'),
                    "false" => result.push('0'),
                    // __COUNTER__ 等特殊宏在 expand_macros 阶段已被替换为数字,
                    // 但若用户在 #if 中直接写, 仍按 0 兖底 (与 GCC 一致)
                    _ => {
                        // -Wundef: 未定义标识符警告
                        if self.warn_undef {
                            self.diags.push(Diagnostic::warn(
                                "W0202",
                                format!("\"{}\" is not defined, evaluated to 0", ident),
                                Span::point(&self.file, self.cur_line, 1),
                            ));
                        }
                        result.push('0');
                    },
                }
            } else {
                result.push(chars[i]);
                i += 1;
            }
        }
        result
    }

    // 三元: cond ? then : else
    fn parse_ternary(bytes: &[u8], pos: &mut usize) -> PPInt {
        let cond = Self::parse_or_expr(bytes, pos);
        Self::skip_ws(bytes, pos);
        if *pos < bytes.len() && bytes[*pos] == b'?' {
            *pos += 1;
            let then_val = Self::parse_ternary(bytes, pos);
            Self::skip_ws(bytes, pos);
            if *pos < bytes.len() && bytes[*pos] == b':' {
                *pos += 1;
            }
            let else_val = Self::parse_ternary(bytes, pos);
            // 两个分支按通常算术转换合并类型，再取值。
            let (t, e, uns) = then_val.promote(else_val);
            let v = if cond.v != 0 { t } else { e };
            PPInt { v, uns }
        } else {
            cond
        }
    }

    fn parse_or_expr(bytes: &[u8], pos: &mut usize) -> PPInt {
        let mut val = Self::parse_and_expr(bytes, pos);
        Self::skip_ws(bytes, pos);
        while *pos + 1 < bytes.len() && bytes[*pos] == b'|' && bytes[*pos + 1] == b'|' {
            *pos += 2;
            let rhs = Self::parse_and_expr(bytes, pos);
            val = PPInt::signed((val.v != 0 || rhs.v != 0) as i64);
            Self::skip_ws(bytes, pos);
        }
        val
    }

    fn parse_and_expr(bytes: &[u8], pos: &mut usize) -> PPInt {
        let mut val = Self::parse_bit_or(bytes, pos);
        Self::skip_ws(bytes, pos);
        while *pos + 1 < bytes.len() && bytes[*pos] == b'&' && bytes[*pos + 1] == b'&' {
            *pos += 2;
            let rhs = Self::parse_bit_or(bytes, pos);
            val = PPInt::signed((val.v != 0 && rhs.v != 0) as i64);
            Self::skip_ws(bytes, pos);
        }
        val
    }

    fn parse_bit_or(bytes: &[u8], pos: &mut usize) -> PPInt {
        let mut val = Self::parse_bit_xor(bytes, pos);
        loop {
            Self::skip_ws(bytes, pos);
            // 排除 ||
            if *pos < bytes.len()
                && bytes[*pos] == b'|'
                && (*pos + 1 >= bytes.len() || bytes[*pos + 1] != b'|')
            {
                *pos += 1;
                let rhs = Self::parse_bit_xor(bytes, pos);
                let (a, b, uns) = val.promote(rhs);
                val = PPInt { v: a | b, uns };
            } else {
                break;
            }
        }
        val
    }

    fn parse_bit_xor(bytes: &[u8], pos: &mut usize) -> PPInt {
        let mut val = Self::parse_bit_and(bytes, pos);
        loop {
            Self::skip_ws(bytes, pos);
            if *pos < bytes.len() && bytes[*pos] == b'^' {
                *pos += 1;
                let rhs = Self::parse_bit_and(bytes, pos);
                let (a, b, uns) = val.promote(rhs);
                val = PPInt { v: a ^ b, uns };
            } else {
                break;
            }
        }
        val
    }

    fn parse_bit_and(bytes: &[u8], pos: &mut usize) -> PPInt {
        let mut val = Self::parse_eq_expr(bytes, pos);
        loop {
            Self::skip_ws(bytes, pos);
            // 排除 &&
            if *pos < bytes.len()
                && bytes[*pos] == b'&'
                && (*pos + 1 >= bytes.len() || bytes[*pos + 1] != b'&')
            {
                *pos += 1;
                let rhs = Self::parse_eq_expr(bytes, pos);
                let (a, b, uns) = val.promote(rhs);
                val = PPInt { v: a & b, uns };
            } else {
                break;
            }
        }
        val
    }

    /// 相等比较：任一侧无符号则按 `u64` 比，否则按 `i64` 比。
    fn eq_vals(a: PPInt, b: PPInt) -> PPInt {
        let (x, y, uns) = a.promote(b);
        let eq = if uns { x == y } else { (x as i64) == (y as i64) };
        PPInt::signed(eq as i64)
    }

    /// 有序比较，语义同 `eq_vals`。
    fn cmp_vals(a: PPInt, b: PPInt) -> std::cmp::Ordering {
        let (x, y, uns) = a.promote(b);
        if uns {
            x.cmp(&y)
        } else {
            (x as i64).cmp(&(y as i64))
        }
    }

    fn parse_eq_expr(bytes: &[u8], pos: &mut usize) -> PPInt {
        let mut val = Self::parse_cmp_expr(bytes, pos);
        loop {
            Self::skip_ws(bytes, pos);
            if *pos + 1 < bytes.len() {
                if bytes[*pos] == b'=' && bytes[*pos + 1] == b'=' {
                    *pos += 2;
                    let rhs = Self::parse_cmp_expr(bytes, pos);
                    val = Self::eq_vals(val, rhs);
                } else if bytes[*pos] == b'!' && bytes[*pos + 1] == b'=' {
                    *pos += 2;
                    let rhs = Self::parse_cmp_expr(bytes, pos);
                    let eq = Self::eq_vals(val, rhs);
                    val = PPInt::signed((eq.v == 0) as i64);
                } else {
                    break;
                }
            } else {
                break;
            }
        }
        val
    }

    fn parse_cmp_expr(bytes: &[u8], pos: &mut usize) -> PPInt {
        let mut val = Self::parse_shift_expr(bytes, pos);
        loop {
            Self::skip_ws(bytes, pos);
            if *pos < bytes.len() {
                let (op, len) = match bytes[*pos..] {
                    [b'<', b'=', ..] => ("le", 2),
                    [b'>', b'=', ..] => ("ge", 2),
                    [b'<', ..] => ("lt", 1),
                    [b'>', ..] => ("gt", 1),
                    _ => ("none", 0),
                };
                if op != "none" {
                    *pos += len;
                    let rhs = Self::parse_shift_expr(bytes, pos);
                    let ord = Self::cmp_vals(val, rhs);
                    let r = match op {
                        "lt" => ord == std::cmp::Ordering::Less,
                        "gt" => ord == std::cmp::Ordering::Greater,
                        "le" => ord != std::cmp::Ordering::Greater,
                        "ge" => ord != std::cmp::Ordering::Less,
                        _ => unreachable!(),
                    };
                    val = PPInt::signed(r as i64);
                } else {
                    break;
                }
            } else {
                break;
            }
        }
        val
    }

    fn parse_shift_expr(bytes: &[u8], pos: &mut usize) -> PPInt {
        let mut val = Self::parse_add_expr(bytes, pos);
        loop {
            Self::skip_ws(bytes, pos);
            let is_shl = *pos + 1 < bytes.len() && bytes[*pos] == b'<' && bytes[*pos + 1] == b'<';
            let is_shr = *pos + 1 < bytes.len() && bytes[*pos] == b'>' && bytes[*pos + 1] == b'>';
            if is_shl || is_shr {
                *pos += 2;
                // 移位结果的类型只跟左操作数走；x86 的移位指令取 cl 的低 6 位，
                // gcc 在 `#if` 里同样如此（`1 << 64` 得 1）。
                let n = (Self::parse_add_expr(bytes, pos).v as u32) & 63;
                let v = if is_shl {
                    val.v.wrapping_shl(n)
                } else if val.uns {
                    val.v >> n
                } else {
                    ((val.v as i64) >> n) as u64
                };
                val = PPInt { v, uns: val.uns };
            } else {
                break;
            }
        }
        val
    }

    fn parse_add_expr(bytes: &[u8], pos: &mut usize) -> PPInt {
        let mut val = Self::parse_mul_expr(bytes, pos);
        loop {
            Self::skip_ws(bytes, pos);
            if *pos < bytes.len() {
                if bytes[*pos] == b'+' || bytes[*pos] == b'-' {
                    let sub = bytes[*pos] == b'-';
                    *pos += 1;
                    let rhs = Self::parse_mul_expr(bytes, pos);
                    let (a, b, uns) = val.promote(rhs);
                    let v = if uns {
                        if sub {
                            a.wrapping_sub(b)
                        } else {
                            a.wrapping_add(b)
                        }
                    } else if sub {
                        (a as i64).wrapping_sub(b as i64) as u64
                    } else {
                        (a as i64).wrapping_add(b as i64) as u64
                    };
                    val = PPInt { v, uns };
                } else {
                    break;
                }
            } else {
                break;
            }
        }
        val
    }

    fn parse_mul_expr(bytes: &[u8], pos: &mut usize) -> PPInt {
        let mut val = Self::parse_unary(bytes, pos);
        loop {
            Self::skip_ws(bytes, pos);
            if *pos < bytes.len() {
                let op = bytes[*pos];
                if op == b'*' || op == b'/' || op == b'%' {
                    *pos += 1;
                    let rhs = Self::parse_unary(bytes, pos);
                    let (a, b, uns) = val.promote(rhs);
                    // `#if` 的整数运算按平台语义回绕（gcc 同样是 wrap）。debug 构建
                    // 开着溢出检查，裸 `*=` 会让 lmathlib.c 这类含大常量乘法的
                    // 头在预处理阶段直接 panic，而 release 构建静默通过 —— 同一个
                    // 输入在两种构建下「一个报错一个不报」，判据就失去意义。
                    let v = match (op, uns) {
                        (b'*', true) => a.wrapping_mul(b),
                        (b'*', false) => (a as i64).wrapping_mul(b as i64) as u64,
                        (b'/', true) => a.checked_div(b).unwrap_or(0),
                        (b'/', false) => (a as i64).checked_div(b as i64).unwrap_or(0) as u64,
                        (b'%', true) => a.checked_rem(b).unwrap_or(0),
                        _ => (a as i64).checked_rem(b as i64).unwrap_or(0) as u64,
                    };
                    val = PPInt { v, uns };
                } else {
                    break;
                }
            } else {
                break;
            }
        }
        val
    }

    fn parse_unary(bytes: &[u8], pos: &mut usize) -> PPInt {
        Self::skip_ws(bytes, pos);
        if *pos < bytes.len() {
            if bytes[*pos] == b'!' {
                *pos += 1;
                let v = Self::parse_unary(bytes, pos);
                return PPInt::signed((v.v == 0) as i64);
            }
            if bytes[*pos] == b'-' {
                *pos += 1;
                let v = Self::parse_unary(bytes, pos);
                // 一元负号保持操作数的符号性（C11 6.5.3.3）。
                return PPInt {
                    v: v.v.wrapping_neg(),
                    uns: v.uns,
                };
            }
            if bytes[*pos] == b'+' {
                *pos += 1;
                return Self::parse_unary(bytes, pos);
            }
            if bytes[*pos] == b'~' {
                *pos += 1;
                let v = Self::parse_unary(bytes, pos);
                return PPInt {
                    v: !v.v,
                    uns: v.uns,
                };
            }
            if bytes[*pos] == b'(' {
                *pos += 1;
                let val = Self::parse_ternary(bytes, pos);
                Self::skip_ws(bytes, pos);
                if *pos < bytes.len() && bytes[*pos] == b')' {
                    *pos += 1;
                }
                return val;
            }
        }
        Self::parse_primary(bytes, pos)
    }

    fn parse_primary(bytes: &[u8], pos: &mut usize) -> PPInt {
        Self::skip_ws(bytes, pos);
        // `#if C`（C 是 `L'\400'`）于是走错分支（`widechar-1.c` 实测）
        if *pos + 2 < bytes.len() {
            let (skip, wide) = match bytes[*pos] {
                b'L' | b'u' | b'U' if bytes[*pos + 1] == b'\'' => (1, true),
                b'u' if bytes[*pos + 1] == b'8' && bytes[*pos + 2] == b'\'' => (2, true),
                _ => (0, false),
            };
            if wide {
                *pos += skip;
                return PPInt::signed(Self::parse_char_const_wide(bytes, pos));
            }
        }
        if *pos < bytes.len() && bytes[*pos] == b'\'' {
            return PPInt::signed(Self::parse_char_const(bytes, pos));
        }
        Self::parse_number(bytes, pos)
    }

    /// 解析字符常量: 'A', '\n', '\x41', '\0' 等
    ///
    /// 转义表不在此复制 —— 走 [`crate::cpp::const_text::decode_string_escapes`] 真源,
    /// 多字符常量按 [lex.con] 逐字节大端折叠 (同 g++)。旧实现是第八份手写 `match`,
    /// 且 `b'0'` 分支抢在八进制分支之前, 于是 `#if '\0101'` 静默折成 0 (g++ 是 65);
    /// `\x` 被硬截 2 位; 多字符常量 `'ab'` 只取第一个字符。
    fn parse_char_const(bytes: &[u8], pos: &mut usize) -> i64 {
        debug_assert!(bytes[*pos] == b'\'');
        *pos += 1; // skip '
        let start = *pos;
        // 扫到收尾引号: 转义序列 (如 `'\''`) 里的引号跟着反斜杠一起跳过
        while *pos < bytes.len() && bytes[*pos] != b'\'' {
            if bytes[*pos] == b'\\' && *pos + 1 < bytes.len() {
                *pos += 2;
            } else {
                *pos += 1;
            }
        }
        let body = String::from_utf8_lossy(&bytes[start..*pos]);
        let mut val: i64 = 0;
        for &b in &crate::cpp::const_text::decode_string_escapes(&body) {
            val = (val << 8) | i64::from(b);
        }
        // skip closing '
        if *pos < bytes.len() && bytes[*pos] == b'\'' {
            *pos += 1;
        }
        val
    }

    fn parse_char_const_wide(bytes: &[u8], pos: &mut usize) -> i64 {
        debug_assert!(bytes[*pos] == b'\'');
        *pos += 1; // skip '
        let start = *pos;
        while *pos < bytes.len() && bytes[*pos] != b'\'' {
            if bytes[*pos] == b'\\' && *pos + 1 < bytes.len() {
                *pos += 2;
            } else {
                *pos += 1;
            }
        }
        let body = &bytes[start..*pos];
        let val: i64 = if body.first() == Some(&b'\\') {
            match crate::cpp::const_text::decode_escape(body, 0) {
                Some(d) => i64::from(d.value),
                None => String::from_utf8_lossy(body)
                    .chars()
                    .nth(1)
                    .map_or(0, |c| i64::from(c as u32)),
            }
        } else {
            String::from_utf8_lossy(body)
                .chars()
                .next()
                .map_or(0, |c| i64::from(c as u32))
        };
        if *pos < bytes.len() && bytes[*pos] == b'\'' {
            *pos += 1;
        }
        val
    }

    fn parse_number(bytes: &[u8], pos: &mut usize) -> PPInt {
        Self::skip_ws(bytes, pos);
        let start = *pos;
        if *pos < bytes.len() && bytes[*pos].is_ascii_digit() {
            while *pos < bytes.len()
                && (bytes[*pos].is_ascii_alphanumeric() || bytes[*pos] == b'\'')
            {
                *pos += 1;
            }
            let s = std::str::from_utf8(&bytes[start..*pos]).unwrap_or("0");
            // 规则不在这里复制 —— 走 [`crate::cpp::const_text`] 真源 (多基数 / C++14
            // `'` 分隔符 / u·l 后缀)。旧实现缺 `0o` 前缀, 于是 `#if 0o17` 会折成 0
            // 而**走错条件编译分支** (静默错值, 不是干净拒绝)。
            // 数值仍按上游口径装进 `PPInt`：64 位无符号位模式 + 符号性，否则
            // `#if ((ULONG_MAX >> 31) >> 31) >= 3` 会判假。真源能解析 64 位全宽，
            // 不再有 `u64::from_str_radix` 失败后静默变 0 那一支。
            let v = crate::cpp::const_text::parse_integer_literal_text(s).unwrap_or(0) as u64;
            let body = crate::tokens::strip_int_suffix(s);
            let sfx = &s[body.len()..];
            let has_unsigned = sfx.chars().any(|c| c == 'u' || c == 'U');
            let uns = has_unsigned || v > i64::MAX as u64;
            PPInt { v, uns }
        } else {
            PPInt::signed(0)
        }
    }

    fn skip_ws(bytes: &[u8], pos: &mut usize) {
        while *pos < bytes.len() && (bytes[*pos] == b' ' || bytes[*pos] == b'\t') {
            *pos += 1;
        }
    }

    // __has_* 特殊宏求值 (在宏展开之前执行)
    /// 替换 __has_include/__has_include_next/__has_attribute/__has_builtin/
    /// __has_feature/__has_extension/__has_embed/__has_c_attribute 为实际值
    fn replace_has_macros(&self, expr: &str) -> String {
        let mut result = expr.to_string();
        result = self.replace_has_include(&result);
        result = self.replace_has_include_next(&result);
        result = self.replace_has_embed(&result);
        result = self.replace_has_attr_like(&result, "__has_attribute", Self::is_known_attribute);
        result =
            self.replace_has_attr_like(&result, "__has_c_attribute", Self::is_known_c_attribute);
        result = self.replace_has_attr_like(&result, "__has_builtin", Self::is_known_builtin);
        result = self.replace_has_attr_like(&result, "__has_feature", Self::is_known_feature);
        result = self.replace_has_attr_like(&result, "__has_extension", Self::is_known_feature);
        result = self.replace_has_cpp_attribute(&result);
        result
    }

    /// C23 __has_embed(header-name ...): 文件是否存在 (忽略 limit 等参数)
    fn replace_has_embed(&self, expr: &str) -> String {
        let mut result = String::with_capacity(expr.len());
        let bytes = expr.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if i + 11 <= bytes.len()
                && &bytes[i..i + 11] == b"__has_embed"
                && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_')
                && (i + 11 >= bytes.len()
                    || !bytes[i + 11].is_ascii_alphanumeric() && bytes[i + 11] != b'_')
            {
                let mut j = i + 11;
                while j < bytes.len() && bytes[j] == b' ' {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'(' {
                    j += 1;
                    while j < bytes.len() && bytes[j] == b' ' {
                        j += 1;
                    }
                    // 提取路径: "file" 或 <file> 形式
                    let path = if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'<') {
                        let start = j;
                        let close_ch = if bytes[j] == b'"' { b'"' } else { b'>' };
                        j += 1;
                        while j < bytes.len() && bytes[j] != close_ch {
                            j += 1;
                        }
                        if j < bytes.len() {
                            j += 1;
                        }
                        expr[start..j]
                            .trim()
                            .trim_matches(|c| c == '"' || c == '<' || c == '>')
                            .to_string()
                    } else {
                        String::new()
                    };
                    // 跳过剩余参数 (limit(...) 等) 至 ')' 并求值
                    let mut depth = 1;
                    while j < bytes.len() && depth > 0 {
                        if bytes[j] == b'(' {
                            depth += 1;
                        } else if bytes[j] == b')' {
                            depth -= 1;
                        }
                        if depth > 0 {
                            j += 1;
                        }
                    }
                    let found = !path.is_empty() && self.find_has_include(&path);
                    result.push_str(if found { "1" } else { "0" });
                    if j < bytes.len() {
                        j += 1;
                    } // skip )
                    i = j;
                    continue;
                }
            }
            result.push(bytes[i] as char);
            i += 1;
        }
        result
    }

    fn replace_has_include(&self, expr: &str) -> String {
        let mut result = String::with_capacity(expr.len());
        let bytes = expr.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            // 检查 __has_include (13 字符)
            if i + 13 <= bytes.len()
                && &bytes[i..i + 13] == b"__has_include"
                && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_')
                && (i + 13 >= bytes.len()
                    || !bytes[i + 13].is_ascii_alphanumeric() && bytes[i + 13] != b'_')
            {
                let mut j = i + 13;
                while j < bytes.len() && bytes[j] == b' ' {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'(' {
                    j += 1;
                    while j < bytes.len() && bytes[j] == b' ' {
                        j += 1;
                    }
                    let path_start = j;
                    // 跳过到 )
                    let mut depth = 1;
                    while j < bytes.len() && depth > 0 {
                        if bytes[j] == b'(' {
                            depth += 1;
                        } else if bytes[j] == b')' {
                            depth -= 1;
                        }
                        if depth > 0 {
                            j += 1;
                        }
                    }
                    let path = expr[path_start..j]
                        .trim()
                        .trim_matches(|c| c == '<' || c == '>' || c == '"');
                    let found = self.find_has_include(path);
                    result.push_str(if found { "1" } else { "0" });
                    if j < bytes.len() {
                        j += 1;
                    } // skip )
                    i = j;
                    continue;
                }
            }
            result.push(bytes[i] as char);
            i += 1;
        }
        result
    }

    /// 替换 __has_include_next(...) 为 1 或 0
    /// 与 __has_include 类似, 但跳过 base_dir (当前文件所在目录)
    fn replace_has_include_next(&self, expr: &str) -> String {
        let mut result = String::with_capacity(expr.len());
        let bytes = expr.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            // 检查 __has_include_next (18 字符)
            if i + 18 <= bytes.len()
                && &bytes[i..i + 18] == b"__has_include_next"
                && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_')
                && (i + 18 >= bytes.len()
                    || !bytes[i + 18].is_ascii_alphanumeric() && bytes[i + 18] != b'_')
            {
                let mut j = i + 18;
                while j < bytes.len() && bytes[j] == b' ' {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'(' {
                    j += 1;
                    while j < bytes.len() && bytes[j] == b' ' {
                        j += 1;
                    }
                    let path_start = j;
                    // 跳过到 )
                    let mut depth = 1;
                    while j < bytes.len() && depth > 0 {
                        if bytes[j] == b'(' {
                            depth += 1;
                        } else if bytes[j] == b')' {
                            depth -= 1;
                        }
                        if depth > 0 {
                            j += 1;
                        }
                    }
                    let path = expr[path_start..j]
                        .trim()
                        .trim_matches(|c| c == '<' || c == '>' || c == '"');
                    let found = self.find_has_include_next(path);
                    result.push_str(if found { "1" } else { "0" });
                    if j < bytes.len() {
                        j += 1;
                    } // skip )
                    i = j;
                    continue;
                }
            }
            result.push(bytes[i] as char);
            i += 1;
        }
        result
    }

    fn replace_has_attr_like<F>(&self, expr: &str, macro_name: &str, check: F) -> String
    where
        F: Fn(&str) -> bool,
    {
        let mut result = String::with_capacity(expr.len());
        let bytes = expr.as_bytes();
        let name_len = macro_name.len();
        let mut i = 0;
        while i < bytes.len() {
            if i + name_len <= bytes.len()
                && &bytes[i..i + name_len] == macro_name.as_bytes()
                && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_')
                && (i + name_len >= bytes.len()
                    || !bytes[i + name_len].is_ascii_alphanumeric() && bytes[i + name_len] != b'_')
            {
                let mut j = i + name_len;
                while j < bytes.len() && bytes[j] == b' ' {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'(' {
                    j += 1;
                    while j < bytes.len() && bytes[j] == b' ' {
                        j += 1;
                    }
                    let arg_start = j;
                    let mut depth = 1;
                    while j < bytes.len() && depth > 0 {
                        if bytes[j] == b'(' {
                            depth += 1;
                        } else if bytes[j] == b')' {
                            depth -= 1;
                        }
                        if depth > 0 {
                            j += 1;
                        }
                    }
                    let arg = expr[arg_start..j].trim();
                    let val = if check(arg) { "1" } else { "0" };
                    result.push_str(val);
                    if j < bytes.len() {
                        j += 1;
                    }
                    i = j;
                    continue;
                }
            }
            result.push(bytes[i] as char);
            i += 1;
        }
        result
    }

    /// 替换 __has_cpp_attribute(name) 为属性版本号
    /// 与 replace_has_attr_like 类似，但返回属性日期值而非 0/1
    fn replace_has_cpp_attribute(&self, expr: &str) -> String {
        let mut result = String::with_capacity(expr.len());
        let bytes = expr.as_bytes();
        let name = b"__has_cpp_attribute";
        let name_len = name.len();
        let mut i = 0;
        while i < bytes.len() {
            if i + name_len <= bytes.len()
                && &bytes[i..i + name_len] == name
                && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_')
                && (i + name_len >= bytes.len()
                    || !bytes[i + name_len].is_ascii_alphanumeric() && bytes[i + name_len] != b'_')
            {
                let mut j = i + name_len;
                while j < bytes.len() && bytes[j] == b' ' {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'(' {
                    j += 1;
                    while j < bytes.len() && bytes[j] == b' ' {
                        j += 1;
                    }
                    let arg_start = j;
                    let mut depth = 1;
                    while j < bytes.len() && depth > 0 {
                        if bytes[j] == b'(' {
                            depth += 1;
                        } else if bytes[j] == b')' {
                            depth -= 1;
                        }
                        if depth > 0 {
                            j += 1;
                        }
                    }
                    let arg = expr[arg_start..j].trim();
                    result.push_str(Self::cpp_attribute_value(arg));
                    if j < bytes.len() {
                        j += 1;
                    }
                    i = j;
                    continue;
                }
            }
            result.push(bytes[i] as char);
            i += 1;
        }
        result
    }

    fn find_has_include(&self, path: &str) -> bool {
        let path = path.trim();
        let abs = Path::new(path);
        if abs.is_absolute() {
            return abs.exists();
        }
        // 相对当前文件
        let p = self.base_dir.join(path);
        if p.exists() {
            return true;
        }
        // -I 路径
        for dir in &self.include_paths {
            if dir.join(path).exists() {
                return true;
            }
        }
        // -isystem 路径
        for dir in &self.system_paths {
            if dir.join(path).exists() {
                return true;
            }
        }
        // 标准系统路径
        let system_dirs = [
            "/usr/local/include",
            "/usr/include",
            "/usr/include/x86_64-linux-gnu",
            "/usr/include/aarch64-linux-gnu",
            "/usr/include/linux",
            "/usr/include/asm",
            "/usr/include/asm-generic",
        ];
        for dir in &system_dirs {
            if Path::new(dir).join(path).exists() {
                return true;
            }
        }
        false
    }

    /// __has_include_next 搜索: 跳过 base_dir (当前文件所在目录),
    /// 仅搜索 -I / -isystem / 标准系统路径。
    /// GCC 语义: 从当前文件的 include 路径的下一个位置开始搜索,
    /// 用于包装头文件中查找 "下一个" 同名头文件。
    fn find_has_include_next(&self, path: &str) -> bool {
        let path = path.trim();
        let abs = Path::new(path);
        if abs.is_absolute() {
            return abs.exists();
        }
        // 注意: 跳过 base_dir (与 find_has_include 的唯一区别)
        // -I 路径
        for dir in &self.include_paths {
            if dir.join(path).exists() {
                return true;
            }
        }
        // -isystem 路径
        for dir in &self.system_paths {
            if dir.join(path).exists() {
                return true;
            }
        }
        // 标准系统路径
        let system_dirs = [
            "/usr/local/include",
            "/usr/include",
            "/usr/include/x86_64-linux-gnu",
            "/usr/include/aarch64-linux-gnu",
            "/usr/include/linux",
            "/usr/include/asm",
            "/usr/include/asm-generic",
        ];
        for dir in &system_dirs {
            if Path::new(dir).join(path).exists() {
                return true;
            }
        }
        false
    }

    fn is_known_attribute(attr: &str) -> bool {
        // GCC 的「保留标识符」写法：`__fallthrough__` 与 `fallthrough` 是同一个属性
        // （手册明说两侧下划线形式等价），所以 `__has_attribute(…)` 的查询名必须先
        // 归一化再比。这一步必须在**唯一入口**上做：早先只比裸名时，内核
        // `include/linux/compiler_attributes.h:214` 的
        //     `#if __has_attribute(__fallthrough__)`
        // 被 dcc 答成 0 ⇒ 内核退到 `#else` 支 `do {} while (0)  /* fallthrough */`，
        // 而那条只能靠注释识别（dcc 不做）⇒ 实测 localmodconfig 全树刷出 44 185 条
        // W0501（gcc 同配置只有个位数）。两条路径（展开时的 5441 行与整行替换的
        // `replace_has_attr_like`）都走本函数，改这一处就同时罩住。
        let attr = attr.trim().trim_matches('_');
        matches!(
            attr,
            "packed"
                | "aligned"
                | "noreturn"
                | "unused"
                | "used"
                | "section"
                | "visibility"
                | "always_inline"
                | "noinline"
                | "format"
                | "nonnull"
                | "cleanup"
                | "deprecated"
                | "fallthrough"
                | "weak"
                | "constructor"
                | "destructor"
                | "vector_size"
                | "may_alias"
                | "transparent_union"
                | "malloc"
                | "returns_twice"
                | "pure"
                | "const"
                | "warn_unused_result"
                | "sentinel"
                | "format_arg"
                | "maybe_unused"
                | "nodiscard"
                | "reproducible"
                | "unsequenced"
                | "returns_nonnull"
                | "assume"
                | "naked"
                | "hot"
                | "cold"
                | "no_instrument_function"
                // 内核 `include/linux/compiler-gcc.h` 用 `__has_attribute(__no_sanitize_coverage__)`
                // 决定 `__no_sanitize_coverage` 是否展开成 `__attribute__((...))`，而
                // `__noinstr_section()`（compiler_types.h:436）把该宏拼进 `noinstr`。
                // 这里答 0 ⇒ noinstr 函数丢掉「不许插桩」属性 ⇒ KCOV 的
                // `__sanitizer_cov_trace_pc` 被塞进 `.noinstr.text`，硬中断里在
                // area==NULL 的自检窗口内取指即空指针 ⇒ #PF 递归 ⇒ 栈守卫页。
                // 其余三个是 parser.rs 已实现的 no_sanitize 族，一并声明支持以保持
                // 与 GCC 的 `__has_attribute` 语义一致。
                | "no_sanitize_coverage"
                | "no_sanitize"
                | "no_sanitize_address"
                | "no_address_safety_analysis"
                | "noclone"
                | "noipa"
                | "nocf_check"
                | "alloc_size"
                | "assume_aligned"
                | "externally_visible"
                | "no_reorder"
                | "optimize"
                | "no_split_stack"
                | "patchable_function_entry"
                | "mode"
        )
    }

    /// C23 标准属性 (__has_c_attribute 用): 返回 1 表示支持
    fn is_known_c_attribute(attr: &str) -> bool {
        let a = attr.trim().trim_matches('_');
        matches!(
            a,
            "deprecated"
                | "fallthrough"
                | "maybe_unused"
                | "nodiscard"
                | "noreturn"
                | "unsequenced"
                | "reproducible"
                | "assume"
                | "nonnull"
                | "returns_nonnull"
        )
    }

    /// C++20 __has_cpp_attribute: 返回属性标准化版本号 (YYYYMML)
    /// 未知属性返回 "0"
    fn cpp_attribute_value(attr: &str) -> &'static str {
        let a = attr.trim().trim_matches('_');
        match a {
            "nodiscard" => "201603L",
            "maybe_unused" => "201603L",
            "fallthrough" => "201603L",
            "deprecated" => "201309L",
            "carries_dependency" => "200809L",
            "no_unique_address" => "201803L",
            "likely" => "201803L",
            "unlikely" => "201803L",
            "assume" => "202207L",
            _ => "0",
        }
    }

    /// `__has_builtin` 的判据: 名字集合来自内置符号表 (D3 —— 原先这里是
    /// 一份 287 行 / 266 个名字的 `matches!` 名单, 与 C++ 侧的内置表各写一遍且无交叉
    /// 校验, 漂移了 25 个名字)。判据 = `__builtin_` 前缀 ∩ 表内名字 ∪ 名字集合名单;
    /// 未登记的名字 (含未知 `__builtin_*`) 一律答 0, 与合一前一致。
    /// 表里没建模签名的 GCC 内建仍由 `builtin_symbols::C_NAME_ONLY_BUILTINS` 兜住,
    /// 那张名单只是**名字集合**, 不定义任何签名。
    fn is_known_builtin(name: &str) -> bool {
        // Use the shared C/C++ builtin name table as the single source of
        // truth, including the `_FloatN` suffix fallback.
        crate::cpp::builtin_symbols::is_gcc_builtin_name(name.trim())
    }

    /// Clang __has_feature: 检测编译器特性支持
    /// 返回 DCC 实际支持或兼容的特性列表
    fn is_known_feature(name: &str) -> bool {
        let name = name.trim();
        matches!(
            name,
            // 原子操作
            "c_atomic"
                | "cxx_atomic"
                // 线程局部存储
                | "tls"
                // 属性支持
                | "enumerator_attributes"
                | "aligned_alloc"
                // 诊断相关
                | "diagnose_if"
                // 类型特征 (Clang 兼容)
                | "is_identifier"
                // 标准特性
                | "blocks"
                | "attribute_deprecated_with_message"
                | "attribute_unused"
                // 溢出内建
                | "builtin_add_overflow"
                | "builtin_sub_overflow"
                | "builtin_mul_overflow"
                // C11 特性
                | "c_alignas"
                | "c_alignof"
                | "c_atomic"
                | "c_generic_selections"
                | "c_static_assert"
                | "c_thread_local"
                // C23 特性
                | "c23_aligned_alloc"
                | "c23_attribute_deprecated"
                | "c23_attribute_fallthrough"
                | "c23_attribute_nodiscard"
                | "c23_constexpr"
                | "c23_true_false_nullptr"
                // GCC 兼容特性
                | "attribute_weak"
                | "attribute_visibility"
                | "attribute_section"
                | "attribute_cleanup"
                | "attribute_format"
                | "attribute_always_inline"
                | "attribute_noinline"
                | "attribute_noreturn"
                | "attribute_packed"
                | "attribute_used"
                | "attribute_constructor"
                | "attribute_destructor"
                // 类型支持
                | "int128"
                | "char16_t"
                | "char32_t"
                // 其他
                | "attribute_cf_returns_not_retained"
                | "attribute_cf_returns_retained"
                | "objc"
                | "modules"
        )
    }

    // 全局类型注册表: 头文件缓存
    // 设计: 缓存已处理头文件的输出和宏状态, 避免重复解析
    // 缓存键: 文件路径 + 内容哈希
    // 缓存值: 预处理输出 + 宏定义

    fn init_cache_dir() -> Option<PathBuf> {
        // 单测注入的临时缓存根 (见 `CacheRootGuard`): 生产构建里这段恒不存在。
        #[cfg(test)]
        if let Some(root) = CACHE_ROOT_OVERRIDE.with(|c| c.borrow().clone()) {
            let cache = root.join(".dcc").join("cache");
            return fs::create_dir_all(&cache).ok().map(|_| cache);
        }
        // 尝试创建 ~/.dcc/cache/
        if let Ok(home) = std::env::var("HOME") {
            let cache = PathBuf::from(home).join(".dcc").join("cache");
            if fs::create_dir_all(&cache).is_ok() {
                return Some(cache);
            }
        }
        None
    }

    fn hash_content(content: &str) -> u64 {
        // FNV-1a 哈希 (简单高效, 零依赖)
        let mut hash: u64 = 0xcbf29ce484222325;
        for b in content.bytes() {
            hash ^= b as u64;
            hash = hash.wrapping_mul(0x100000001b7);
        }
        hash
    }

    fn hash_macro_state(&self) -> u64 {
        // 预处理语义变更时须 bump 此版本，避免复用过期 include 缓存
        // V16: 宏表摘要改为**加性增量摘要**（`MacroDigest`）。旧版每次 include 都
        //      `keys().collect()` + `sort()` + 全表哈希，内核尺度是 O(include × 宏)；
        //      改成首见全表建摘要、其后 `#define/#undef` 只增减一项。键的数值变了，
        //      旧条目自然 miss（一次性冷读），无需手工清缓存。
        // V15: 「身份宏」（kbuild 逐 TU 不样的 KBUILD_*）不再把**值**烘进键里，只留
        //      「定没定义」——谁真读了它由条目自带的 IDREAD 读数逐项校（见
        //      `TU_IDENTITY_MACROS`）。旧版每个内核 TU 都带着不同的 -DKBUILD_BASENAME，
        //      于是每个 TU 的键都不同、~1300 个头部条目全 miss（实测冷读一个内核
        //      TU 的 -E 要 137-170 s）。这一版改了键的含义，旧条目必然 miss（名字里含
        //      版本号字符串，自动作废），无需手工清缓存。
        // V14: 把「当前编译器二进制的身份」也混进来（与 compile 缓存共用
        //      `incremental::hash_compiler_binary`）。本版改了 `logical_lines`：
        //      未闭合的块注释不再提前结束一directive（宏体内跨行注释），而旧缓存里
        //      存着按旧规则切出来的预处理输出 —— 真树实测：修好后重跑仍报同一个
        //      `expected type`，因为 12 GB 旧缓存在回放。光靠版本号 bump 仍要求
        //      “记得改常量”，进指纹才是机制。
        // V13: 将 include_level 纳入缓存键, 使同一头文件在不同嵌套
        //     深度被 include 时拥有独立的缓存条目, 避免
        //     __INCLUDE_LEVEL__ 值被固化错误。
        // V12: 缓存条目保存完整宏变更集 (新增 + 重新定义 + #undef 删除),
        //     命中时先删后插回放; 旧版只回放新增宏, 丢失对已存在宏的
        //     覆盖 (如 stddef.h 重新定义内置 NULL), 导致冷/热缓存运行
        //     输出不一致。
        let mut hash = Self::hash_content("DCC_PREPROCESSOR_CACHE_V16");
        // 编译器身份：换dcc 就必须作废（见上面 V14 的理由）
        //
        // 但「换 dcc 就整批作废」在迭代开发期代价极大：一个内核 TU 冷读 ~46 s、
        // 命中 0.8 s，而改一行 codegen 也要重编 dcc —— 于是**每次**重编都要求全树
        // 重预处理（~1 万个对象 ⇒ 十几小时纯重复劳动）。留一个显式逃生口：
        // `DCC_INCLUDE_CACHE_NO_BINHASH=1` 时不混二进制指纹，改混
        // `DCC_INCLUDE_CACHE_SALT`（缺省空）——身份就只剩上面的语义版本串。
        // 代价：改了 `preproc.rs` 的**预处理语义**后必须手工 bump 那个版本串，
        // 否则旧条目会被回放。codegen/后端改动不影响本缓存（条目里存的只是预处理
        // 文本、宏表、依赖与 pack 状态），所以「只改后端」时这个取舍是安全的。
        let mut id_hasher = std::collections::hash_map::DefaultHasher::new();
        if std::env::var_os("DCC_INCLUDE_CACHE_NO_BINHASH").is_none() {
            crate::incremental::hash_compiler_binary(&mut id_hasher);
        } else if let Some(salt) = std::env::var_os("DCC_INCLUDE_CACHE_SALT") {
            std::hash::Hasher::write(&mut id_hasher, salt.to_string_lossy().as_bytes());
        }
        hash ^= std::hash::Hasher::finish(&id_hasher);
        hash = hash.wrapping_mul(0x100000001b3);
        // __INCLUDE_LEVEL__: 不同嵌套深度必须独立缓存
        hash ^= self.include_level as u64;
        hash = hash.wrapping_mul(0x100000001b3);
        // 宏表状态：加性摘要已把「身份宏只看定没定义」的口径烘进 `cache` 分量，
        // 且与插入顺序无关（不再排序）。
        hash ^= self
            .macro_state_digests()
            .cache
            .finish(0x9e37_79b9_7f4a_7c15);
        hash.wrapping_mul(0x100000001b3)
    }

    fn get_cache_path(
        &self,
        file_path: &Path,
        content_hash: u64,
        macro_hash: u64,
    ) -> Option<PathBuf> {
        let cache_dir = self.cache_dir.as_ref()?;
        let file_hash = Self::hash_content(&file_path.to_string_lossy());
        let cache_name = format!("v12_{:x}_{:x}_{:x}", file_hash, content_hash, macro_hash);
        Some(cache_dir.join(cache_name))
    }

    /// 缓存条目的依赖闭包是否新鲜：逐个比对依赖文件的内容哈希（任一文件变更/缺失即失效，
    /// 这是依赖感知失效，修的是传递依赖陈旧问题）。
    ///
    /// **同一个路径本轮只读一次**：一次冷读内核 TU 要回放 ~1300 个缓存条目，每个条目又带
    /// 几百个依赖，不记忆就是上百万次全文件 `read+hash`（`perf` 实冷读 `net/core/sock.c`
    /// 量到 175 s，`memcmp`/`memmove`/`malloc` 合计占一半）。记忆的有效期 = 一个
    /// `Preprocessor` 实例 = 一次编译；单次编译内源文件不会变，与旧实现「读磁盘当前内容
    /// 比对」在本轮里等价。拿不到内容仍判不新鲜（与旧行为一致）。
    fn cache_deps_fresh(&self, deps: &[(String, u64)]) -> bool {
        let mut memo = self.dep_fresh_memo.borrow_mut();
        for (path, hash) in deps {
            // 内置 intrinsics 头为伪路径 (编译期内置, 内容恒定), 跳过实读
            if path.starts_with("<builtin:") {
                continue;
            }
            if let Some(&known) = memo.get(path.as_str()) {
                if known != *hash {
                    return false;
                }
                continue;
            }
            match fs::read_to_string(path) {
                Ok(content) => {
                    let got = Self::hash_content(&content);
                    memo.insert(path.clone(), got);
                    if got != *hash {
                        return false;
                    }
                },
                Err(_) => return false,
            }
        }
        true
    }

    /// 探测 include-once 守卫: 跳过注释与空行后, 前两条指令为
    /// `#ifndef X` (或 `#if !defined(X)`) + `#define X` 即视为守卫,
    /// 且守卫的匹配 `#endif` 必须是文件最后一个指令 (守卫后无内容),
    /// 守卫层不允许 #else/#elif。若守卫之外还有指令 (如 tracepoint.h
    /// 在守卫外定义 TRACE_EVENT, 每次包含都须重读), 返回 None,
    /// 不能走整体跳过快路径。
    fn detect_include_guard(text: &str) -> Option<String> {
        let mut in_block_comment = false;
        // 收集所有指令行 (去 #)
        let mut directives: Vec<&str> = Vec::new();
        let mut first: Option<&str> = None;
        let mut second: Option<&str> = None;
        for line in text.split('\n') {
            let line = line.trim();
            if in_block_comment {
                if line.contains("*/") {
                    in_block_comment = false;
                }
                continue;
            }
            if line.is_empty() {
                continue;
            }
            if line.starts_with("//") {
                continue;
            }
            if line.starts_with("/*") {
                if !line.contains("*/") {
                    in_block_comment = true;
                }
                continue;
            }
            // 指令前出现代码 → 不是守卫文件
            let after_hash = line.strip_prefix('#')?;
            let d = after_hash.trim_start();
            if first.is_none() {
                first = Some(d);
            } else if second.is_none() {
                second = Some(d);
            }
            directives.push(d);
        }
        // 第一条指令必须是 `#ifndef X` 或 `#if !defined(X)`
        let (guard, ifndef_idx) = {
            let f = first?;
            if let Some(rest) = f.strip_prefix("ifndef ") {
                (rest.trim().to_string(), 0usize)
            } else {
                let rest = f.strip_prefix("if !defined(")?;
                let name = rest.trim_end_matches(')').trim();
                if name.is_empty() || name.contains(')') {
                    return None;
                }
                (name.to_string(), 0usize)
            }
        };
        // 第二条指令必须是 `#define <guard> ...`
        let ok = second
            .map(|s| {
                s.strip_prefix("define ")
                    .map(|rest| rest.trim_start().starts_with(guard.as_str()))
                    .unwrap_or(false)
            })
            .unwrap_or(false);
        if !ok {
            return None;
        }
        // 从守卫 #if 起扫描: 匹配 #endif 必须是最后一个指令,
        // 守卫层不得出现 #else/#elif (否则宏已定义时须走 else 分支)
        let mut depth = 0i32;
        for (i, d) in directives.iter().enumerate().skip(ifndef_idx) {
            let d = d.trim_start();
            if d.starts_with("if ")
                || d.starts_with("if\t")
                || d.starts_with("ifdef ")
                || d.starts_with("ifdef\t")
                || d.starts_with("ifndef ")
                || d.starts_with("ifndef\t")
                || d.starts_with("if !defined(")
            {
                depth += 1;
            } else if d.starts_with("endif") {
                depth -= 1;
                if depth == 0 {
                    // 守卫 #endif 之后不能有其它指令
                    return if i == directives.len() - 1 { Some(guard) } else { None };
                }
            } else if depth == 1 && (d.starts_with("else") || d.starts_with("elif")) {
                // 守卫层 #else/#elif: 宏已定义时 GCC 会处理 else 分支, 不能跳过
                return None;
            }
        }
        None
    }

    /// 比较两个宏定义是否语义等价 (params/body/variadic 全同)。
    fn macro_def_eq(a: &MacroDef, b: &MacroDef) -> bool {
        a.params == b.params && a.body == b.body && a.variadic == b.variadic
    }

    /// 本轮某个身份宏的定义指纹；未定义记 0（FNV-1a 对真实定义不会出 0，当哨兵用）。
    fn identity_def_hash(&self, name: &str) -> u64 {
        let def = match self.macros.get(name) {
            None => return 0,
            Some(d) => d,
        };
        let mut h = Self::hash_content(name);
        if let Some(params) = &def.params {
            for p in params {
                h ^= Self::hash_content(p);
                h = h.wrapping_mul(0x100000001b3);
            }
        }
        h ^= Self::hash_content(&def.body);
        h ^ u64::from(def.variadic)
    }

    /// 展开/条件求值读到某个名字时调用：只有身份宏才记账。
    fn note_identity_read(&self, name: &str) {
        if !TU_IDENTITY_MACROS.contains(&name) {
            return;
        }
        let hash = self.identity_def_hash(name);
        let mut stack = self.identity_scopes.borrow_mut();
        if let Some(top) = stack.last_mut() {
            match top.reads.iter_mut().find(|(n, _)| n == name) {
                Some(slot) => {
                    if slot.1 != hash {
                        // 同一个名字在本层被读到过两个值（文件自己重定义了它）：
                        // 分不清哪个才是「外来的」，这一份就不落缓存。
                        top.conflicted = true;
                    }
                },
                None => top.reads.push((name.to_string(), hash)),
            }
        }
    }

    /// 命中前的校：条目记下的每一条读数都必须等于本轮的定义指纹。
    fn identity_reads_match(&self, recorded: &[(String, u64)]) -> bool {
        recorded
            .iter()
            .all(|(name, hash)| self.identity_def_hash(name) == *hash)
    }

    /// 回放一个命中条目时，把它记的读数并入本层（父层因此继承子层的依赖）。
    fn adopt_identity_reads(&self, recorded: &[(String, u64)]) {
        let mut stack = self.identity_scopes.borrow_mut();
        if let Some(top) = stack.last_mut() {
            for (name, hash) in recorded {
                match top.reads.iter_mut().find(|(n, _)| n == name) {
                    Some(slot) => {
                        if slot.1 != *hash {
                            top.conflicted = true;
                        }
                    },
                    None => top.reads.push((name.clone(), *hash)),
                }
            }
        }
    }

    /// 本层现在能否落一份缓存：取该写入的读数；本层 conflicted 时返 `None`（不落）。
    fn take_identity_for_save(&self) -> Option<Vec<(String, u64)>> {
        let stack = self.identity_scopes.borrow();
        stack
            .last()
            .filter(|s| !s.conflicted)
            .map(|s| s.reads.clone())
    }

    fn load_from_cache(&self, cache_path: &Path) -> Option<MacroCacheData> {
        let content = fs::read_to_string(cache_path).ok()?;
        let mut lines = content.lines();

        // 第一行: 标记（V9：多了 PACK 段，旧条目直接当 miss）
        if lines.next()? != "DCC_CACHE_V9" {
            return None;
        }

        // 第二行: COUNTER_DELTA <n> — 本头文件处理期间的 __COUNTER__ 消耗量
        let line = lines.next()?;
        let counter_delta = {
            let rest = line.strip_prefix("COUNTER_DELTA\t")?;
            rest.trim().parse().unwrap_or(0)
        };

        // IDREAD 段: <宏名>\t<当时该宏的定义指纹（未定义记 0）>。空段是常态（绝大多数
        // 文件从不读身份宏），那时候条目在所有 TU 里都可复用。
        let mut identity = Vec::new();
        if lines.next()? != "IDREAD" {
            return None;
        }
        for line in lines.by_ref() {
            if line == "END_IDREAD" {
                break;
            }
            if let Some((n, h)) = line.split_once('\t') {
                if let Ok(hash) = u64::from_str_radix(h, 16) {
                    identity.push((n.to_string(), hash));
                }
            }
        }

        // DEPS 段: <path>\t<hash_hex>
        let mut deps = Vec::new();
        if lines.next()? != "DEPS" {
            return None;
        }
        for line in lines.by_ref() {
            if line == "END_DEPS" {
                break;
            }
            if let Some((p, h)) = line.split_once('\t') {
                if let Ok(hash) = u64::from_str_radix(h, 16) {
                    deps.push((p.to_string(), hash));
                }
            }
        }

        // REMOVED 段: 处理期间被 #undef 删除的宏名 (逐行)
        let mut removed = Vec::new();
        if lines.next()? != "REMOVED" {
            return None;
        }
        for line in lines.by_ref() {
            if line == "END_REMOVED" {
                break;
            }
            removed.push(line.to_string());
        }

        // 读取预处理输出 (直到 END_OUTPUT 标记)
        let mut output = String::new();
        for line in lines.by_ref() {
            if line == "END_OUTPUT" {
                break;
            }
            output.push_str(line);
            output.push('\n');
        }

        // LINESPANS 段: 相对 out_start\tfile\tsrc_start\tcount (逐行)
        let mut line_spans = Vec::new();
        if lines.next()? == "LINESPANS" {
            for line in lines.by_ref() {
                if line == "END_LINESPANS" {
                    break;
                }
                let parts: Vec<&str> = line.splitn(4, '\t').collect();
                if parts.len() == 4 {
                    if let (Ok(rel), Ok(src), Ok(count)) = (
                        parts[0].trim().parse::<u32>(),
                        parts[2].trim().parse::<u32>(),
                        parts[3].trim().parse::<u32>(),
                    ) {
                        line_spans.push((rel, parts[1].to_string(), src, count));
                    }
                }
            }
        }

        // PACK 段: 头文件处理期间的 #pragma pack 状态。
        // ENTRY\t<栈顶 n|-> 后跟 EVENTS 段 (<rel>\t<n|-> 逐行) 与 STACK 段 (<n|-> 逐行)。
        let mut pack = PackCacheData::default();
        if lines.next()? != "PACK" {
            return None;
        }
        let entry_line = lines.next()?;
        pack.entry_stack = Self::parse_pack_stack(entry_line.strip_prefix("ENTRY\t")?)?;
        if lines.next()? != "EVENTS" {
            return None;
        }
        for line in lines.by_ref() {
            if line == "END_EVENTS" {
                break;
            }
            let (rel, val) = line.split_once('\t')?;
            pack.events
                .push((rel.trim().parse().ok()?, Self::parse_pack_value(val)?));
        }
        for line in lines.by_ref() {
            if line == "END_PACK" {
                break;
            }
            pack.exit_stack.push(Self::parse_pack_value(line)?);
        }

        // 读取宏定义
        let mut macros = Vec::new();
        for line in lines {
            if line.is_empty() {
                continue;
            }
            // 格式: NAME\tPARAMS\tVARIADIC\tBODY
            let parts: Vec<&str> = line.splitn(4, '\t').collect();
            if parts.len() >= 4 {
                let name = parts[0].to_string();
                let params = if parts[1] == "-" {
                    None
                } else {
                    // 零参 function-like 宏缓存为 ""；旧版 split 会误读成 [""]
                    let p: Vec<String> = parts[1]
                        .split(',')
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_string())
                        .collect();
                    Some(p)
                };
                let variadic = parts[2] == "1";
                let body = parts[3].to_string();
                macros.push((
                    name,
                    MacroDef {
                        params,
                        body,
                        variadic,
                    },
                ));
            }
        }

        Some((output, macros, removed, deps, counter_delta, line_spans, identity, pack))
    }

    /// 解析缓存里的 pack 值: `-` 表示 None (默认对齐), 其余为十进制对齐。
    fn parse_pack_value(s: &str) -> Option<Option<usize>> {
        let s = s.trim();
        if s == "-" {
            Some(None)
        } else {
            s.parse::<usize>().ok().map(Some)
        }
    }

    /// 解析 pack 栈: 逗号分隔的 `-`/十进制值, 空串表示空栈。
    fn parse_pack_stack(s: &str) -> Option<Vec<Option<usize>>> {
        let s = s.trim();
        if s.is_empty() {
            return Some(Vec::new());
        }
        let mut stack = Vec::new();
        for part in s.split(',') {
            stack.push(Self::parse_pack_value(part)?);
        }
        Some(stack)
    }

    /// 序列化 pack 栈 (与 `parse_pack_stack` 对称)。
    fn format_pack_stack(stack: &[Option<usize>]) -> String {
        stack
            .iter()
            .map(|p| match p {
                Some(n) => n.to_string(),
                None => "-".to_string(),
            })
            .collect::<Vec<_>>()
            .join(",")
    }
}
/// 守卫存活期间, 本线程 `init_cache_dir` 用指定根当缓存根; 离开作用域自动复原。
#[cfg(test)]
struct CacheRootGuard;

#[cfg(test)]
fn set_cache_root(root: &Path) -> CacheRootGuard {
    CACHE_ROOT_OVERRIDE.with(|c| *c.borrow_mut() = Some(root.to_path_buf()));
    CacheRootGuard
}

#[cfg(test)]
impl Drop for CacheRootGuard {
    fn drop(&mut self) {
        CACHE_ROOT_OVERRIDE.with(|c| *c.borrow_mut() = None);
    }
}
