impl Preprocessor {
    /// 强制包含文件 (GCC -include 语义)
    fn force_include(&mut self, file_path: &str) {
        let path = PathBuf::from(file_path);
        let resolved = if path.exists() {
            path
        } else {
            let mut found = None;
            for dir in &self.include_paths {
                let p = dir.join(file_path);
                if p.exists() {
                    found = Some(p);
                    break;
                }
            }
            if found.is_none() {
                for dir in &self.system_paths {
                    let p = dir.join(file_path);
                    if p.exists() {
                        found = Some(p);
                        break;
                    }
                }
            }
            found.unwrap_or(path)
        };
        match std::fs::read(&resolved) {
            Ok(bytes) => {
                let content = decode_source(&bytes);
                // 强制包含文件也计入 include 图: -MD 依赖 + 缓存依赖闭包
                self.deps.push(resolved.display().to_string());
                self.deps_seen
                    .borrow_mut()
                    .insert(resolved.display().to_string());
                self.dep_hashes
                    .push((resolved.display().to_string(), Self::hash_content(&content)));
                self.dep_hash_seen
                    .borrow_mut()
                    .insert(resolved.display().to_string());
                self.include_count += 1;
                let saved_file = self.file.clone();
                let saved_dir = self.base_dir.clone();
                self.file = Self::normalize_source_path(&resolved);
                self.base_dir = resolved.parent().unwrap_or(Path::new(".")).to_path_buf();
                self.process_text(&content, &self.file.clone());
                self.file = saved_file;
                self.base_dir = saved_dir;
            },
            Err(e) => {
                self.diags.push(Diagnostic::err(
                    "E0209",
                    format!("cannot read forced include {}: {}", resolved.display(), e),
                    Span::point(file_path, 1, 1),
                ));
            },
        }
    }

    fn is_active(&self) -> bool {
        self.cond_stack.iter().all(|c| c.active)
    }

    fn define_builtin(&mut self, name: &str, val: &str) {
        self.note_macro_change();
        self.set_macro(
            name.to_string(),
            MacroDef {
                params: None,
                body: val.to_string(),
                variadic: false,
            },
        );
    }

    fn compile_datetime() -> (String, String) {
        // 简化: 使用固定格式, 实际项目可用 chrono
        let date = "Jul  9 2026";
        let time = "00:00:00";
        (date.to_string(), time.to_string())
    }

    /// 获取当前源文件的最后修改时间戳 (用于 __TIMESTAMP__)
    /// 格式: "Day Mon DD HH:MM:SS YYYY" (如 "Tue Jul  9 10:30:45 2026")
    /// 若无法获取文件时间, 回退到 __DATE__ 和 __TIME__ 的组合
    fn file_timestamp(&self) -> String {
        use std::fs;
        // 尝试获取源文件的完整路径
        let file_path = if Path::new(&self.file).is_absolute() {
            PathBuf::from(&self.file)
        } else {
            self.base_dir.join(&self.file)
        };
        // 尝试读取文件修改时间
        if let Ok(meta) = fs::metadata(&file_path) {
            if let Ok(modified) = meta.modified() {
                return Self::format_system_time(modified);
            }
        }
        // 回退: 使用编译日期/时间
        format!("{} {}", self.compile_date, self.compile_time)
    }

    /// 格式化 SystemTime 为 __TIMESTAMP__ 格式
    /// 格式: "Day Mon DD HH:MM:SS YYYY"
    fn format_system_time(time: std::time::SystemTime) -> String {
        use std::time::UNIX_EPOCH;
        // 计算自 Unix epoch 以来的秒数
        let duration = time.duration_since(UNIX_EPOCH).unwrap_or_default();
        let secs = duration.as_secs() as i64;
        // 简单的日期/时间计算 (不依赖 chrono)
        // 使用 RFC 2822 / C time format 格式
        Self::format_unix_timestamp(secs)
    }

    /// 将 Unix 时间戳格式化为 __TIMESTAMP__ 格式
    /// 格式: "Day Mon DD HH:MM:SS YYYY"
    fn format_unix_timestamp(secs: i64) -> String {
        // 简化的时间计算 (忽略闰秒)
        let days = secs / 86400;
        let day_secs = secs % 86400;
        let hours = day_secs / 3600;
        let minutes = (day_secs % 3600) / 60;
        let seconds = day_secs % 60;

        // 计算年月日 (从 1970-01-01 开始)
        let mut year = 1970i64;
        let mut remaining_days = days;

        // 年份计算
        loop {
            let days_in_year = if Self::is_leap_year(year) { 366 } else { 365 };
            if remaining_days < days_in_year {
                break;
            }
            remaining_days -= days_in_year;
            year += 1;
        }

        // 月份计算
        let is_leap = Self::is_leap_year(year);
        let month_days = [
            31,
            if is_leap { 29 } else { 28 },
            31,
            30,
            31,
            30,
            31,
            31,
            30,
            31,
            30,
            31,
        ];
        let mut month = 0;
        for (i, &days_in_month) in month_days.iter().enumerate() {
            if remaining_days < days_in_month {
                month = i;
                break;
            }
            remaining_days -= days_in_month;
        }
        let day = remaining_days + 1;

        // 星期计算 (1970-01-01 是星期四)
        let weekday = ((days + 4) % 7 + 7) % 7;

        // 格式化输出
        let weekdays = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
        let months = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];

        format!(
            "{} {} {:2} {:02}:{:02}:{:02} {}",
            weekdays[weekday as usize], months[month], day, hours, minutes, seconds, year
        )
    }

    /// 判断是否为闰年
    fn is_leap_year(year: i64) -> bool {
        (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
    }

    /// 向输出写入文本并同步更新 out_lines 计数器
    fn push_out(&mut self, s: &str) {
        self.out_lines += s.bytes().filter(|&b| b == b'\n').count() as u32;
        self.out.push_str(s);
    }

    /// 规范化源文件路径: 相对路径提升为绝对路径, 解析 `.` / `..`.
    ///
    /// 用于 line_map / 诊断文件字段: 保证下游 `enrich_diags` 能用磁盘路径
    /// 读回源文件, 从而把宏展开导致的“行号虚高” clamp 到文件末尾.
    /// 若规范化失败 (罕见), 返回原始路径的字符串形式.
    fn normalize_source_path(p: &Path) -> String {
        let abs = if p.is_absolute() {
            p.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(p))
                .unwrap_or_else(|_| p.to_path_buf())
        };
        // canonicalize 解析符号链接与 `.`/`..`, 需要文件存在; 若失败退化为
        // 仅拼接 cwd 的绝对路径 (不解析 `.`/`..`), 至少下游能打开文件.
        abs.canonicalize()
            .unwrap_or(abs)
            .to_string_lossy()
            .into_owned()
    }

    fn process_text(&mut self, text: &str, file: &str) {
        let saved_file = self.file.clone();
        let saved_in_comment = self.in_comment;
        // `#line`/行标记只在本文件内生效：include 的递归会在这里保存/恢复，
        // 内层头文件里的重映射不会漏给外层，外层也不会污染内层。
        let saved_remap = self.line_remap;
        self.file = file.to_string();
        // Each included source file undergoes translation phase 3 independently.
        // A malformed comment must not consume text from its includer.
        self.in_comment = false;

        // C translation phase 1: trigraph replacement (before line splicing)
        // Only active when -trigraphs is passed.
        let trigraph_text;
        let text = if self.trigraphs {
            trigraph_text = Self::convert_trigraphs(text);
            trigraph_text.as_str()
        } else {
            text
        };

        // 行续接: 合并以 \ 结尾的行, 同时记录每个逻辑行的物理行号范围
        // (SourceLoc 追踪: 诊断/__LINE__/输出行号一律以物理行为准)
        // 汇编模式下保留换行符, 使 GAS .macro 体内语句边界不被合并到单行.
        let logical = Self::logical_lines(text, self.asm_mode, self.cpp_mode);

        let mut active_source = String::new();
        // 与 active_source 中每行对应的物理行号范围 (逻辑行跨度)
        let mut active_spans: Vec<(u32, u32)> = Vec::new();
        // 自上次真正 flush 以来累积文本的**未配对圆括号深度**。
        // 不能靠对 active_source 现算: 指令行会把 active_source take 进
        // BufferedDefine(稍后按历史宏表回放), 现算看到的是空串, 于是紧随其后的
        // #define/#undef 被当成「括号已闭合」立即执行 —— 回放旧段时前一条
        // #undef 的 new=None 又把新定义抹掉。内核 lib/raid/xor/x86/xor-sse.c 的
        // `asm volatile(` 中间夹 `#undef BLOCK` / `#define BLOCK` 就死在这条路径上
        // (BLOCK(0) 不展开 → E0001 expected ';', got Ident)。
        let mut open_depth: i32 = 0;
        // 跨指令延迟展开的缓冲动作 (本文件的 include 递归各自独立)
        let mut pending: Vec<BufferedDefine> = Vec::new();
        // raw 字符串跨度护栏: 跨逻辑行保持状态, 供阶段 3 去注释与指令识别使用
        // (raw 正文里的 `//` / `#` 都不是注释/指令)。
        let mut raw_track = RawTrack::new(self.cpp_mode);
        for ll in &logical {
            self.cur_line = ll.phys_start;
            // 记录原始源行文本 (未去注释), 供诊断 source_line 附着
            self.cur_source_line = Some(ll.text.trim_end().to_string());

            // C translation phase 3 removes comments before preprocessing
            // directives are recognized and before macro expansion.
            let (phase3, starts_in_raw) = {
                let mut s = String::with_capacity(ll.text.len());
                let (in_raw, _) = raw_track.walk_line(&ll.text, Some(&mut s));
                self.in_comment = raw_track.in_comment;
                (s, in_raw)
            };
            let trimmed = phase3.trim();

            // C89 digraph %: is equivalent to # for directive lines
            let trimmed_owned;
            let trimmed = if trimmed.starts_with("%:") && !trimmed[2..].starts_with("%:") {
                // %: at start → # directive prefix
                trimmed_owned = format!("#{}", &trimmed[2..]);
                trimmed_owned.as_str()
            } else {
                trimmed
            };

            if let Some(directive) = trimmed.strip_prefix('#').filter(|_| !starts_in_raw) {
                let unclosed = open_depth > 0;
                if !active_source.is_empty() && !unclosed {
                    self.flush_active_source(&mut active_source, &mut active_spans, &mut pending);
                    open_depth = 0;
                }
                let out_len_before = self.out.len();
                // ISO C 允许指令出现在未闭合的函数调用实参中间 (GCC 测试
                // va-arg-22): 指令立即执行, 但缓冲文本的宏展开须按各行被
                // 读到的时点进行。#define/#undef 影响展开用宏表 → 记录
                // undo 日志并切段, flush 时按历史顺序重放; 其他指令
                // (include/if/pragma...) 先重放已有段以维持源顺序。
                let mut record: Option<BufferedDefine> = None;
                if unclosed && self.is_active() {
                    // 函数式宏调用实参里夹 #define/#undef 时**不能切段**：
                    // 切开的段各自展开，实参被拦腰截断，宏调用只看到前半截
                    // 实参，后半截和收尾的 ')' 原样漏到输出里。C11 6.10.3.1
                    // 规定这种指令在扫描实参时立即执行，实参在收尾 ')' 处
                    // 才展开，用的就是执行过指令后的宏表 —— 与「不切段、
                    // 整段按最终宏表展开」一致。
                    // 内核实例：nouveau 的 nvif/ioctl.h 在
                    // struct_group_tagged(...) 实参里插 #define，切段后
                    // 展开出空成员列表 + 多余的 ')'（E0003）。
                    let in_macro_args =
                        Self::ends_inside_func_macro_invocation(&active_source, &self.macros);
                    let after_hash = directive.trim_start();
                    if let Some(rest) = after_hash.strip_prefix("define") {
                        if let Some(name) = Self::directive_macro_name(rest) {
                            if !in_macro_args {
                                record = Some(BufferedDefine {
                                    text: std::mem::take(&mut active_source),
                                    spans: std::mem::take(&mut active_spans),
                                    name,
                                    prev: None,
                                    new: None,
                                });
                            }
                        }
                    } else if let Some(rest) = after_hash.strip_prefix("undef") {
                        if let Some(name) = Self::directive_macro_name(rest) {
                            if !in_macro_args {
                                record = Some(BufferedDefine {
                                    text: std::mem::take(&mut active_source),
                                    spans: std::mem::take(&mut active_spans),
                                    name,
                                    prev: None,
                                    new: None,
                                });
                            }
                        }
                    } else if !pending.is_empty() {
                        self.replay_pending(&mut pending);
                    }
                }
                if let Some(mut bd) = record {
                    bd.prev = self.macros.get(&bd.name).cloned();
                    self.process_directive(trimmed, ll.phys_start);
                    bd.new = self.macros.get(&bd.name).cloned();
                    pending.push(bd);
                } else {
                    self.process_directive(trimmed, ll.phys_start);
                }
                if self.out.len() == out_len_before {
                    self.preserve_lines(ll.phys_start, ll.phys_end);
                }
            } else if self.is_active() {
                active_source.push_str(&phase3);
                active_source.push('\n');
                active_spans.push((ll.phys_start, ll.phys_end));
                open_depth += Self::paren_depth(&phase3);
                // 检测 _Pragma 操作符: 如果当前行包含 _Pragma, 立即刷新
                // `_Pragma` must take effect before later lines; raw-string
                // text containing the word is not an operator.
                if !starts_in_raw && trimmed.starts_with("_Pragma") && open_depth <= 0 {
                    self.flush_active_source(&mut active_source, &mut active_spans, &mut pending);
                    open_depth = 0;
                }
            } else {
                self.preserve_lines(ll.phys_start, ll.phys_end);
            }
        }
        if !active_source.is_empty() {
            self.flush_active_source(&mut active_source, &mut active_spans, &mut pending);
        }

        if self.in_comment {
            self.diags.push(self.err_at(
                "E0207",
                "unterminated block comment".to_string(),
                self.cur_line.max(1),
            ));
        }
        self.in_comment = saved_in_comment;
        self.file = saved_file;
        self.line_remap = saved_remap;
    }

    /// 对累积的活跃源码块做宏展开并写入输出。
    ///
    /// 跨指令缓冲段 (pending) 先按历史时点重放展开, 再展开当前段。
    fn flush_active_source(
        &mut self,
        src: &mut String,
        spans: &mut Vec<(u32, u32)>,
        pending: &mut Vec<BufferedDefine>,
    ) {
        if !pending.is_empty() {
            self.replay_pending(pending);
        }
        let taken_src = std::mem::take(src);
        let taken_spans = std::mem::take(spans);
        self.emit_expanded_source(&taken_src, &taken_spans);
    }

    /// 展开一段缓冲文本并按行输出 (行号映射 + _Pragma 处理)。
    ///
    /// `spans` 与 `src` 中的行一一对应: (phys_start, phys_end)。
    /// 展开结果逐行写出; 空行/注释行跳过, 不输出空行填充。
    /// 行号追踪由 line_map 负责, 不再保持输出行号与源行号物理对齐。
    fn emit_expanded_source(&mut self, src: &str, spans: &[(u32, u32)]) {
        let phys_lines: Vec<u32> = spans.iter().map(|&(s, _)| s).collect();
        // `-fpreprocessed`：输入已展开过，标识符原样输出（GCC 同口径）。
        let expanded = if self.preprocessed_input {
            src.to_string()
        } else {
            self.expand_macros(src, &phys_lines)
        };
        // 立即应用展开阶段累积的 _Pragma 字符串, 以确保后续 # 指令能感知其效果
        let pragmas: Vec<(String, u32)> = std::mem::take(&mut *self.pending_pragmas.borrow_mut());
        for (p, line_no) in pragmas {
            self.apply_pragma_string(&p, line_no);
        }
        let lines: Vec<&str> = expanded.split('\n').collect();
        for (i, &(phys_start, _phys_end)) in spans.iter().enumerate() {
            let line = lines.get(i).copied().unwrap_or("");
            // 行映射记**逻辑行号**：`#line`/行标记生效时，`file` 已经换成标记里的
            // 文件名，行号必须同步换成标记里的行号，否则 (file, line) 自相矛盾
            // （诊断、DWARF 行表、`-E` 行标记都会带着这个矛盾）。
            let logical_start = self.apply_line_remapping(phys_start);
            // 始终输出占位行以保持输出行号与源行号同步
            // (注释行/空行/_Pragma 行均需占位)
            let out_start = self.out_lines + 1;
            if !line.trim().is_empty() {
                self.push_out(line);
                if !line.ends_with('\n') {
                    self.push_out("\n");
                }
            } else {
                self.push_out("\n");
            }
            self.line_map.push(LineSpan {
                out_start,
                file: self.file.clone(),
                src_start: logical_start,
                count: 1,
            });
        }
        // 兜底: 展开结果行数多于输入行数时写全，并映射到最后一个源行。
        let fallback_phys = spans.last().map(|&(s, _)| s).unwrap_or(1);
        let fallback_src = self.apply_line_remapping(fallback_phys);
        for line in lines.iter().skip(spans.len()) {
            if !line.is_empty() {
                let out_start = self.out_lines + 1;
                self.push_out(line);
                self.push_out("\n");
                self.line_map.push(LineSpan {
                    out_start,
                    file: self.file.clone(),
                    src_start: fallback_src,
                    count: 1,
                });
            }
        }
    }

    /// 重放跨指令缓冲段: 逆序 undo 宏表到最早快照, 顺序展开输出各段并
    /// replay 对应 #define/#undef; 结束后宏表与最新状态一致 (无净变更)。
    fn replay_pending(&mut self, pending: &mut Vec<BufferedDefine>) {
        if pending.is_empty() {
            return;
        }
        for bd in pending.iter().rev() {
            self.restore_macro(&bd.name, &bd.prev);
        }
        for bd in pending.drain(..) {
            self.emit_expanded_source(&bd.text, &bd.spans);
            self.restore_macro(&bd.name, &bd.new);
        }
    }

    /// 宏表恢复: Some(d) 重新注册, None 删除 (undo/replay 共用)。
    /// 走 `set_macro`/`remove_macro`：replay 期间 `emit_expanded_source` 会拿
    /// `current_macro_hash` 做展开缓存键，摘要必须跟得上历史宏表，否则会用
    /// 「最终状态」的键命中「历史状态」的展开结果。
    fn restore_macro(&mut self, name: &str, def: &Option<MacroDef>) {
        match def {
            Some(d) => {
                self.set_macro(name.to_string(), d.clone());
            },
            None => {
                self.remove_macro(name);
            },
        }
        // replay 的历史宏表与最终状态不同；token 视图按 version 缓存，必须让它失效。
        self.note_macro_change();
    }

    /// 从 #define/#undef 指令参数中提取目标宏名
    fn directive_macro_name(rest: &str) -> Option<String> {
        let rest = rest.trim_start();
        let name: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) {
            None
        } else {
            Some(name)
        }
    }

    /// 不再输出空行填充。
    /// 行号追踪由 line_map 负责, 此处只记录映射关系。
    fn preserve_lines(&mut self, start: u32, _end: u32) {
        let out_start = self.out_lines + 1;
        // 不发空行, 只记录 line_map 以便后续行号反查
        let logical_start = self.apply_line_remapping(start);
        self.line_map.push(LineSpan {
            out_start,
            file: self.file.clone(),
            src_start: logical_start,
            count: 0, // 无实际输出行
        });
    }

    /// 构造一条带当前源行文本的诊断 (E 系列)。
    /// source_line 在产生时即附着正确文件的源码行, 避免 enrich_diags
    /// 从主文件取同名行 (头文件中的 #error 不再显示主文件的注释行)。
    fn err_at(&self, code: &'static str, msg: String, line: u32) -> Diagnostic {
        let mut d = Diagnostic::err(code, msg, Span::point(&self.file, line, 1));
        if let Some(src) = &self.cur_source_line {
            d = d.with_source(src.clone());
        }
        d
    }

    /// 构造一条带当前源行文本的诊断 (W 系列), 语义同 err_at。
    fn warn_at(&self, code: &'static str, msg: String, line: u32) -> Diagnostic {
        let mut d = Diagnostic::warn(code, msg, Span::point(&self.file, line, 1));
        if let Some(src) = &self.cur_source_line {
            d = d.with_source(src.clone());
        }
        d
    }

    /// 添加一条警告诊断, 但根据以下条件过滤或升级:
    /// 1. system_header 模式下抑制所有警告
    /// 2. diag_state.ignored 包含该警告的 GCC 名称或代码时抑制
    /// 3. diag_state.as_error 包含该警告的 GCC 名称或代码时升级为错误
    fn push_warning(&mut self, diag: Diagnostic) {
        // system_header 抑制所有警告
        if self.system_header {
            return;
        }
        // 检查 diag_state: ignored / as_error
        let gcc_names = Self::warning_code_to_gcc_names(diag.code);
        let is_ignored = self.diag_state.ignored.contains(diag.code)
            || gcc_names
                .iter()
                .any(|n| self.diag_state.ignored.contains(*n));
        if is_ignored {
            return;
        }
        let is_error = self.diag_state.as_error.contains(diag.code)
            || gcc_names
                .iter()
                .any(|n| self.diag_state.as_error.contains(*n));
        if is_error {
            // 升级为错误
            let mut err = Diagnostic::err(diag.code, diag.msg, diag.span);
            if let Some(src) = &diag.source_line {
                err = err.with_source(src.clone());
            }
            if let Some(h) = &diag.hint {
                err = err.with_hint(h.clone());
            }
            self.diags.push(err);
            return;
        }
        self.diags.push(diag);
    }

    /// 将内部警告代码映射到 GCC -W 名称列表.
    /// 用于 #pragma GCC diagnostic ignored/error "-Wxxx" 匹配.
    fn warning_code_to_gcc_names(code: &str) -> Vec<&'static str> {
        match code {
            "W0001" => vec!["pragma-warning"],
            "W0200" => vec!["warning"],
            "W0201" => vec!["macro-depth"],
            "W0002" => vec!["implicit-int"],
            "W0003" => vec!["format"],
            "W0004" => vec!["asm-goto-label"],
            "W0005" => vec!["asm-operand"],
            "W0007" => vec!["asm-operand"],
            "W0008" => vec!["asm-operand"],
            _ => vec![],
        }
    }

    /// 检查文本中是否存在未闭合的 ( (忽略字符串/字符字面量内的括号)。
    /// 用于判断宏调用是否跨越 #ifdef/#endif 边界: 如 struct_group(headers, ...)
    /// 实参中包含 #ifdef 块时, process_file 不能在 #ifdef 处截断宏调用。
    /// 文本里未配对 `(` 的净深度（字符串/字符字面量里的括号不计）。
    /// 跨行判断「是否仍在括号内」必须用调用方维护的累计值（见 process_text
    /// open_depth）: 缓冲段可能已被 take 走，对残余文本现算会漏掉前文。
    fn paren_depth(s: &str) -> i32 {
        let mut depth = 0i32;
        let mut in_string = false;
        let mut in_char = false;
        let mut escape = false;
        for c in s.chars() {
            if in_string {
                if escape {
                    escape = false;
                } else if c == '\\' {
                    escape = true;
                } else if c == '"' {
                    in_string = false;
                }
                continue;
            }
            if in_char {
                if escape {
                    escape = false;
                } else if c == '\\' {
                    escape = true;
                } else if c == '\'' {
                    in_char = false;
                }
                continue;
            }
            match c {
                '"' => in_string = true,
                '\'' => in_char = true,
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {},
            }
        }
        depth
    }

    /// 扫描文本末尾时点还处于未闭合状态的 '(' 中，是否有位于函数式宏名之后的。
    /// 用于判断 #define/#undef 是否落在宏调用实参内部（此时不能切段，见主循环注释）。
    fn ends_inside_func_macro_invocation(text: &str, macros: &FastStrMap<MacroDef>) -> bool {
        let b = text.as_bytes();
        // 每个未闭合 '(' 前面紧邻的标识符（不是标识符则为 None）
        let mut stack: Vec<Option<String>> = Vec::new();
        let mut last_ident: Option<String> = None;
        let mut i = 0;
        while i < b.len() {
            let c = b[i];
            match c {
                b'"' | b'\'' => {
                    let quote = c;
                    i += 1;
                    while i < b.len() {
                        if b[i] == b'\\' {
                            i += 2;
                        } else if b[i] == quote {
                            i += 1;
                            break;
                        } else {
                            i += 1;
                        }
                    }
                    last_ident = None;
                },
                b'(' => {
                    stack.push(last_ident.take());
                    i += 1;
                },
                b')' => {
                    stack.pop();
                    last_ident = None;
                    i += 1;
                },
                b'/' if i + 1 < b.len() && b[i + 1] == b'/' => {
                    while i < b.len() && b[i] != b'\n' {
                        i += 1;
                    }
                    last_ident = None;
                },
                c if c.is_ascii_alphabetic() || c == b'_' => {
                    let s = i;
                    while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                        i += 1;
                    }
                    last_ident = Some(text[s..i].to_string());
                },
                c if c.is_ascii_digit() => {
                    while i < b.len()
                        && (b[i].is_ascii_alphanumeric() || b[i] == b'.' || b[i] == b'_')
                    {
                        i += 1;
                    }
                    last_ident = None;
                },
                c if c.is_ascii_whitespace() => {
                    // 标识符与 '(' 之间允许空白
                    i += 1;
                },
                _ => {
                    last_ident = None;
                    i += 1;
                },
            }
        }
        stack.iter().flatten().any(|name| {
            macros
                .get(name)
                .map(|d| d.params.is_some())
                .unwrap_or(false)
        })
    }

    /// 获取当前字符集设置 (C23 #pragma locale)
    pub fn charset(&self) -> &str {
        &self.charset
    }

    /// 计算 self.out 已写入的行数 (1-based)
    fn count_out_lines(&self) -> u32 {
        // 行数 = 换行符个数 + 1 (如果非空)
        let mut n = 1u32;
        for c in self.out.chars() {
            if c == '\n' {
                n += 1;
            }
        }
        n
    }

    /// 把 `_Pragma("...")` 中的字符串当作一行 #pragma 处理
    /// (不在源码中插入新行, 而是直接调用对应的 handler)
    /// `line_no` 是 _Pragma 被检测时记录的 out 行号 (即 _Pragma
    /// 在输出流中"逻辑上"所在的行), 用来精确对齐 pack_history
    pub fn apply_pragma_string(&mut self, pragma_text: &str, line_no: u32) {
        let text = pragma_text.trim();
        // 仅处理 pack 相关的 _Pragma; 其他类型仍走 process_directive 路径
        // (GCC diagnostic / weak / STDC / once 等不依赖行号)
        if let Some(rest) = text.strip_prefix("pack") {
            self.handle_pragma_pack(rest.trim(), line_no);
        } else {
            // 构造 "#pragma ..." 形式的伪指令, 复用 process_directive
            let pseudo = format!("#pragma {}", pragma_text);
            self.process_directive(&pseudo, line_no);
        }
    }

    /// 去除单行文本中的注释 (静态版本, 用于指令/表达式处理)
    fn strip_comments(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let chars: Vec<char> = text.chars().collect();
        let len = chars.len();
        let mut i = 0;
        while i < len {
            if chars[i] == '"' {
                out.push('"');
                i += 1;
                while i < len && chars[i] != '"' {
                    if chars[i] == '\\' && i + 1 < len {
                        out.push(chars[i]);
                        i += 1;
                    }
                    out.push(chars[i]);
                    i += 1;
                }
                if i < len {
                    out.push('"');
                    i += 1;
                }
                continue;
            }
            if chars[i] == '\'' {
                out.push('\'');
                i += 1;
                while i < len && chars[i] != '\'' && chars[i] != '\n' {
                    if chars[i] == '\\' && i + 1 < len {
                        out.push(chars[i]);
                        i += 1;
                    }
                    out.push(chars[i]);
                    i += 1;
                }
                if i < len && chars[i] == '\'' {
                    out.push('\'');
                    i += 1;
                }
                continue;
            }
            if i + 1 < len && chars[i] == '/' && chars[i + 1] == '*' {
                out.push(' ');
                i += 2;
                while i + 1 < len && !(chars[i] == '*' && chars[i + 1] == '/') {
                    i += 1;
                }
                if i + 1 < len {
                    i += 2;
                }
                continue;
            }
            if i + 1 < len && chars[i] == '/' && chars[i + 1] == '/' {
                out.push(' ');
                while i < len && chars[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            out.push(chars[i]);
            i += 1;
        }
        out
    }

    /// 扫一行，返回 (行末是否仍在块注释里, 行末的 `\` 是否是真续行符)。
    ///
    /// 字符串/字符字面量里的 `/*` 与 `\` 不算；`//` 行注释吃掉整行尾。
    /// 为什么需要这个状态：见 [`Self::logical_lines`] 的理由。
    fn scan_line_comment_state(line: &str, mut in_comment: bool) -> (bool, bool) {
        let b: Vec<char> = line.chars().collect();
        let mut i = 0usize;
        while i < b.len() {
            let c = b[i];
            if in_comment {
                if c == '*' && i + 1 < b.len() && b[i + 1] == '/' {
                    in_comment = false;
                    i += 2;
                    continue;
                }
                i += 1;
                continue;
            }
            if c == '"' || c == '\'' {
                let q = c;
                i += 1;
                while i < b.len() {
                    if b[i] == '\\' {
                        i += 2;
                        continue;
                    }
                    if b[i] == q {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                continue;
            }
            if c == '/' && i + 1 < b.len() && b[i + 1] == '*' {
                in_comment = true;
                i += 2;
                continue;
            }
            if c == '/' && i + 1 < b.len() && b[i + 1] == '/' {
                break;
            }
            if c == '\\' {
                // 转义：只看下一步就是（`a\\b` 里的两个反斜杠是一对）。行尾判据
                // 不看这里，理由见函数末尾的注释。
                i += 2;
                continue;
            }
            i += 1;
        }
        // 【引号里的行尾 `\` 也是续行符】C 的拼接（5.1.1.2p2）在**分词之前**做，
        // 与此刻是否在字符串/字符常量里无关。上面那趟扫描遇到开引号就整段跳到收引号
        // 或行尾，未闭合时根本走不到 `c == '\\'` 那一支 ⇒ 返回 false。实测
        // `limits-stringlit.c` 的 `#define STR2 "0123…\<换行>0123…"`：宏体被截在
        // 行尾，续行以游离 token 落在文件作用域（`error[E0003]: expected type, got
        // Number`）。所以行尾判据只看**原始行**，不再看扫描结果；`//` 注释里的行尾
        // `\` 本来就该继续注释（拼接后注释到下一行为止），一并按拼接处理。
        (in_comment, line.ends_with('\\'))
    }

    /// 将物理行合并为逻辑行 (行尾 `\` 与下一行**直接**拼接，两个字符一起删)，
    /// 同时记录每个逻辑行覆盖的物理行号范围。
    ///
    /// 【为什么要跟踪未闭合的块注释】C 只说「行尾不是 `\` 就结束这条directive」，但
    /// **块注释本身可以吃掉若干物理行**；gcc 就把未闭合的注释当成「逻辑行还没完」。
    /// 内核大量依赖这个行为，典型是 `include/linux/printk.h` 的 `__printk_index_emit`：
    /// 宏体里夹了一段跨行注释，注释的中间行**不带** `\`。按「只看行尾 `\`」的旧写法，
    /// `#define` 会在 `/*` 那行提前结束，后半截宏体就以游离 token 落在文件作用域（症状：
    /// `error[E0003]: expected type, got RBrace/KwWhile` 指向 `printk.h:441` 的巨列号，
    /// 同时调用点的展开被挖空），直接卡住 `scripts/mod/devicetable-offsets.s`。
    /// 对照：`/tmp/itcase/pp2.c` 同形下 gcc 给出完整展开，旧 dcc 泄漏宏体。
    fn logical_lines(text: &str, asm_mode: bool, cpp: bool) -> Vec<LogicalLine> {
        let _ = asm_mode;
        let mut out = Vec::new();
        let mut phys = 1u32;
        let mut continued: Option<(String, u32)> = None; // (累积文本, 起始物理行)
        let mut raw = RawTrack::new(cpp);
        let mut in_comment = false;
        for line in text.split('\n') {
            let line = line.strip_suffix('\r').unwrap_or(line);
            let (_raw_start, raw_end) = raw.walk_line(line, None);
            let (still_comment, scanned_bs) = Self::scan_line_comment_state(line, in_comment);
            in_comment = still_comment;
            // 扫描结果给出「注释外的行尾反斜杠」，再按本地 `filter(|_| !raw_end)` 的
            // 口径排除 raw 字符串正文里的那一些；跨行块注释的 `in_comment` 照旧生效。
            let ends_with_bs = scanned_bs && !raw_end;
            // 摘掉行尾 `\` 的判据只看扫描结果：`ends_with_bs` 已经是「在注释外」的行尾反斜杠
            // （注释里先遇到 `*/` 闭合后，同一行末尾的 `\` 仍然算真续行符）。
            // 不按「本行开头在注释里」一律保留，否则 `*/` + `\` 那一行的 `\` 会被留在输出里。
            let body = if ends_with_bs {
                line[..line.len() - '\\'.len_utf8()].to_string()
            } else {
                line.to_string()
            };
            let cont = ends_with_bs || in_comment;
            if cont {
                // 拼接时**不补空格**：C 删除的是「反斜杠 + 换行」这两个字符，不是换成
                // 空白。补空格会把 `#define S "abc\` + `def"` 粘成 `"abc def"`（值多一个
                // 空格），也会把唯一被折叠的宏体撑胖。行尾本来就有的空格在 `body` 里。
                match &mut continued {
                    Some((acc, _)) => acc.push_str(&body),
                    None => {
                        continued = Some((body, phys));
                    },
                }
            } else if let Some((mut acc, start)) = continued.take() {
                acc.push_str(&body);
                out.push(LogicalLine {
                    text: acc,
                    phys_start: start,
                    phys_end: phys,
                });
            } else {
                out.push(LogicalLine {
                    text: body,
                    phys_start: phys,
                    phys_end: phys,
                });
            }
            phys += 1;
        }
        if let Some((acc, start)) = continued.take() {
            out.push(LogicalLine {
                text: acc,
                phys_start: start,
                phys_end: phys - 1,
            });
        }
        out
    }

    fn process_directive(&mut self, line: &str, line_no: u32) {
        let after_hash = line[1..].trim_start();
        // 处理行续接 (\ at end)
        let directive = after_hash;

        // GNU 行标记 `# 42 "file.c" [1|2|3|4]`：gcc/clang 的 `-E` 输出与 ccache
        // 的 direct mode 用它携带「下一行来自哪个文件的第几行」。C 标准里没有这个
        // 拼写，语义与 `#line 42 "file.c"` 相同；第 4 个起的 flag 只说明「进入/
        // 返回某个文件、是否系统头」，文件名本身已经在标记里，不需要维护栈。
        //
        // 为什么数字开头不能落到后面「忽略未知指令」：`.i` 直传时整份输入都是这种
        // 行，忽略掉就等于把所有 `__LINE__`/诊断压回物理行号（ccache 的 direct
        // mode 也就拿不到源文件归属）。
        if directive.starts_with(|c: char| c.is_ascii_digit()) {
            if self.is_active() {
                self.handle_linemarker(directive, line_no);
            }
            return;
        }

        // `-fpreprocessed`：输入已预处理过，不再执行宏/条件/include 指令，
        // 只保留行标记（上面已处理）、`#pragma`、`#error`/`#warning`。
        if self.preprocessed_input
            && !directive.starts_with("line")
            && !directive.starts_with("pragma")
            && !directive.starts_with("error")
            && !directive.starts_with("warning")
        {
            return;
        }

        if let Some(rest) = directive.strip_prefix("include_next") {
            // 必须在 "include" 之前匹配，否则 include_next 会被当成 include
            if self.is_active() {
                // ISO C 6.10.2: 先用原始形式试 (<file> / "file" / 绝对路径);
                // 解析失败再做宏展开 (kernel 的 `#include TRACE_INCLUDE(x)` 走这条).
                let raw = rest.trim();
                if Self::is_parsable_include_path(raw) {
                    self.do_include_next(raw, line_no);
                } else {
                    let expanded = self.expand_macros(raw, &[self.cur_line]);
                    self.do_include_next(expanded.trim(), line_no);
                }
            }
        } else if let Some(rest) = directive.strip_prefix("include") {
            if self.is_active() {
                let raw = rest.trim();
                if Self::is_parsable_include_path(raw) {
                    self.do_include(raw, line_no);
                } else {
                    // ISO C 6.10.2: 头文件名先做宏展开 (e.g. `#include TRACE_INCLUDE(file)`).
                    let expanded = self.expand_macros(raw, &[self.cur_line]);
                    self.do_include(expanded.trim(), line_no);
                }
            }
        } else if let Some(rest) = directive.strip_prefix("define") {
            if self.is_active() {
                self.do_define(rest.trim());
            }
        } else if let Some(rest) = directive.strip_prefix("undef") {
            if self.is_active() {
                let name = rest.trim();
                self.remove_macro(name);
                self.note_macro_change();
            }
        } else if let Some(rest) = directive.strip_prefix("ifdef") {
            let name = rest.trim();
            self.note_identity_read(name);
            let active = self.is_active() && self.macros.contains_key(name);
            self.cond_stack.push(CondState {
                any_true: active,
                active,
                saw_else: false,
            });
        } else if let Some(rest) = directive.strip_prefix("ifndef") {
            let name = rest.trim();
            self.note_identity_read(name);
            let active = self.is_active() && !self.macros.contains_key(name);
            self.cond_stack.push(CondState {
                any_true: active,
                active,
                saw_else: false,
            });
        } else if directive.starts_with("if")
            && directive.len() > 2
            && !directive.as_bytes()[2].is_ascii_alphanumeric()
        {
            let expr = directive[2..].trim();
            let val = if self.is_active() {
                self.eval_const_expr(expr)
            } else {
                false
            };
            self.cond_stack.push(CondState {
                any_true: val,
                active: val,
                saw_else: false,
            });
        } else if directive.starts_with("elif")
            && directive.len() > 4
            && !directive.as_bytes()[4].is_ascii_alphanumeric()
        {
            let len = self.cond_stack.len();
            if len > 0 {
                let parent_active = if len <= 1 {
                    true
                } else {
                    self.cond_stack[..len - 1].iter().all(|c| c.active)
                };
                let saw_else = self.cond_stack[len - 1].saw_else;
                let any_true = self.cond_stack[len - 1].any_true;
                if saw_else {
                    self.diags
                        .push(self.err_at("E0200", "#elif after #else".to_string(), line_no));
                    return;
                }
                let state = &mut self.cond_stack[len - 1];
                if any_true {
                    state.active = false;
                } else {
                    let expr = directive[4..].trim().to_string();
                    // eval 必须先于 cond_stack 的 mutable borrow 完成
                    drop(state);
                    let val = parent_active && self.eval_const_expr(&expr);
                    let state = &mut self.cond_stack[len - 1];
                    if val {
                        state.any_true = true;
                    }
                    state.active = val;
                }
            }
        } else if directive.starts_with("elifdef ") || directive.starts_with("elifdef\t") {
            let name = directive[8..].trim();
            let len = self.cond_stack.len();
            if len > 0 {
                let parent_active = if len <= 1 {
                    true
                } else {
                    self.cond_stack[..len - 1].iter().all(|c| c.active)
                };
                let saw_else = self.cond_stack[len - 1].saw_else;
                let any_true = self.cond_stack[len - 1].any_true;
                if saw_else {
                    self.diags.push(self.err_at(
                        "E0200",
                        "#elifdef after #else".to_string(),
                        line_no,
                    ));
                    return;
                }
                let state = &mut self.cond_stack[len - 1];
                if any_true {
                    state.active = false;
                } else {
                    self.note_identity_read(name);
                    let val = parent_active && self.macros.contains_key(name);
                    let state = &mut self.cond_stack[len - 1];
                    if val {
                        state.any_true = true;
                    }
                    state.active = val;
                }
            }
        } else if directive.starts_with("elifndef ") || directive.starts_with("elifndef\t") {
            let name = directive[9..].trim();
            let len = self.cond_stack.len();
            if len > 0 {
                let parent_active = if len <= 1 {
                    true
                } else {
                    self.cond_stack[..len - 1].iter().all(|c| c.active)
                };
                let saw_else = self.cond_stack[len - 1].saw_else;
                let any_true = self.cond_stack[len - 1].any_true;
                if saw_else {
                    self.diags.push(self.err_at(
                        "E0200",
                        "#elifndef after #else".to_string(),
                        line_no,
                    ));
                    return;
                }
                let state = &mut self.cond_stack[len - 1];
                if any_true {
                    state.active = false;
                } else {
                    self.note_identity_read(name);
                    let val = parent_active && !self.macros.contains_key(name);
                    let state = &mut self.cond_stack[len - 1];
                    if val {
                        state.any_true = true;
                    }
                    state.active = val;
                }
            }
        } else if directive.starts_with("else") {
            let len = self.cond_stack.len();
            if len > 0 {
                let parent_active = if len <= 1 {
                    true
                } else {
                    self.cond_stack[..len - 1].iter().all(|c| c.active)
                };
                let state = &mut self.cond_stack[len - 1];
                if state.saw_else {
                    self.diags
                        .push(self.err_at("E0201", "duplicate #else".to_string(), line_no));
                    return;
                }
                state.saw_else = true;
                state.active = parent_active && !state.any_true;
                if state.active {
                    state.any_true = true;
                }
            }
        } else if directive.starts_with("endif") {
            if self.cond_stack.pop().is_none() {
                self.diags
                    .push(self.err_at("E0202", "#endif without #if".to_string(), line_no));
            }
        } else if let Some(rest) = directive.strip_prefix("pragma") {
            // [cpp.cond]/6: 条件为假的分支里只有条件指令有效, pragma 一律跳过。
            // 此前 #pragma 全家不查 is_active(), 于是 system.h 里
            // `#if !defined(FLEX_SCANNER) ... #pragma GCC poison malloc realloc`
            // 在 FLEX_SCANNER 已定义时仍把 malloc 毒掉 —— gengtype-lex 的
            // `yyalloc` 因此报 E0210 (探针读数 pass → fail)。
            if !self.is_active() {
                return;
            }
            let pragma_text = rest.trim();
            if pragma_text == "once" {
                // 记录当前文件为 pragma once
                let canonical = Path::new(&self.file)
                    .canonicalize()
                    .unwrap_or_else(|_| Path::new(&self.file).to_path_buf());
                self.pragma_once
                    .insert(canonical.to_string_lossy().to_string());
            } else if let Some(rest) = pragma_text.strip_prefix("GCC diagnostic") {
                self.handle_gcc_diagnostic(rest.trim(), line_no);
            } else if let Some(rest) = pragma_text.strip_prefix("GCC system_header") {
                // #pragma GCC system_header
                // 将剩余文件视为系统头文件, 抑制所有警告
                // (与 GCC 行为一致: 不影响错误, 仅抑制警告)
                if rest.trim().is_empty() {
                    self.system_header = true;
                }
            } else if let Some(rest) = pragma_text.strip_prefix("GCC visibility") {
                // #pragma GCC visibility push
                // #pragma GCC visibility pop
                // #pragma GCC visibility set(default|hidden|protected|internal)
                self.handle_gcc_visibility(rest.trim(), line_no);
            } else if let Some(rest) = pragma_text.strip_prefix("GCC poison") {
                // #pragma GCC poison ident1 ident2 ...
                // 标记标识符为禁用, 后续遇到这些标识符时发出错误.
                // 系统头文件中豁免 (与 GCC 行为一致).
                self.handle_gcc_poison(rest.trim(), line_no);
            } else if let Some(rest) = pragma_text.strip_prefix("pack") {
                // #pragma pack() / pack(1) / pack(2) / pack(4) / pack(8) / pack(16)
                // #pragma pack(push[, n]) / #pragma pack(pop[, n])
                // #pragma pack(push) / #pragma pack(pop)
                // 直接 #pragma 用 0, 让 handle_pragma_pack 自动用 count_out_lines()
                self.handle_pragma_pack(rest.trim(), 0);
            } else if let Some(rest) = pragma_text.strip_prefix("weak") {
                // #pragma weak name
                // 记录弱符号名 (后续在 codegen 中以 weak 链接生成)
                let rest = rest.trim();
                if !rest.is_empty() {
                    // 支持 #pragma weak name 或 #pragma weak(name)
                    let name = rest.trim_start_matches('(').trim_end_matches(')').trim();
                    // 可能有别名: #pragma weak name = other
                    let name = name.split('=').next().unwrap_or("").trim();
                    if !name.is_empty() {
                        self.weak_symbols.insert(name.to_string());
                    }
                }
            } else if pragma_text == "GCC ivdep" {
                // `#pragma GCC ivdep`: 断言下一循环无跨迭代依赖。它唯一的效果是给
                // loop->safelen 一个提示，供向量化器放宽依赖检查；dcc 没有向量化器
                // （见 missing_features.md 的「优化器」行）⇒ 合法 no-op。
                // 不接受这一条会让 `-Wunknown-pragmas` 语境下丢一行诊断，故显式吃掉。
            } else if pragma_text.strip_prefix("GCC unroll").is_some() {
                // `#pragma GCC unroll N` / `#pragma GCC unroll (N)` / 裸 `#pragma GCC
                // unroll`: 循环展开提示。展开器是 codegen 的事，前端只登记指令，与
                // `#pragma unroll` / `#pragma simd` 同一条收集通道。
                self.openmp_pragmas
                    .push((self.file.clone(), line_no, pragma_text.to_string()));
            } else if let Some(rest) = pragma_text.strip_prefix("GCC push_options") {
                // `#pragma GCC push_options [optimize("O2") target("sse4.2") ...]`
                // 把「当前选项状态」压栈。dcc 的选项状态恒为空（没有函数级
                // optimize/target 语义），所以压入的就是这一行写下的文本，供将来
                // 接上函数级上下文时取用；现在只保证配对不错位。
                self.gcc_option_stack.push(rest.trim().to_string());
            } else if pragma_text == "GCC pop_options" {
                // 与 push_options 配对的出栈。空栈时静默忽略（gcc 的
                // "pragma GCC pop_options without prior push_options" 只是 warning）。
                self.gcc_option_stack.pop();
            } else if let Some(rest) = pragma_text.strip_prefix("STDC") {
                // #pragma STDC FENV_ACCESS ON/OFF/DEFAULT
                // #pragma STDC FP_CONTRACT ON/OFF/DEFAULT
                // #pragma STDC CX_LIMITED_RANGE ON/OFF/DEFAULT
                // 走 handle_pragma_stdc 单独函数, 以便单元测试
                self.handle_pragma_stdc(rest.trim(), line_no);
            } else if let Some(rest) = pragma_text.strip_prefix("locale") {
                // C23 #pragma locale: 接受 locale 切换指令
                // 语法形式:
                //   #pragma locale default       -> 重置为 UTF-8
                //   #pragma locale "POSIX"        -> ASCII
                //   #pragma locale reset          -> 重置为 UTF-8
                //   #pragma locale "UTF-8"        -> UTF-8
                //   #pragma locale "ISO-8859-1"   -> ISO-8859-1
                // 实际 locale 切换需要 libc 支持, dcc 记录字符集设置
                // 用于宽字符编码转换
                let arg = rest.trim();
                match arg {
                    "default" | "reset" => self.charset = "UTF-8".to_string(),
                    s if s.starts_with('"') && s.ends_with('"') => {
                        let inner = &s[1..s.len() - 1];
                        match inner {
                            "POSIX" | "C" | "ASCII" => self.charset = "ASCII".to_string(),
                            "UTF-8" | "utf8" => self.charset = "UTF-8".to_string(),
                            "ISO-8859-1" | "latin1" => self.charset = "ISO-8859-1".to_string(),
                            _ => {}, // 未知 locale 静默接受
                        }
                    },
                    _ => {}, // 其他形式静默接受
                }
            } else if pragma_text.starts_with("comment") {
                // #pragma comment(...) — 链接器注释, 忽略
            } else if let Some(rest) = pragma_text.strip_prefix("omp") {
                // #pragma omp ... — 记录 (源文件, 源行号, 指令文本)。
                // 后续 driver 在 -fopenmp 下据此收集 offload entry;
                // 无 -fopenmp 时静默忽略 (与 GCC 一致)。
                // line_no 对直接 #pragma 是物理源行号 (preserve_lines
                // 保证输出行号与输入物理行号一一对应), 位置精确。
                self.openmp_pragmas
                    .push((self.file.clone(), line_no, rest.trim().to_string()));
            } else if pragma_text.starts_with("ident") {
                // #pragma ident "string" — SCCS 标识, 静默接受
                // Solaris/GCC 扩展, 将字符串嵌入目标文件供 what(1) 提取
            } else if pragma_text.starts_with("sccs") {
                // #pragma sccs "string" — SCCS 标识, 静默接受
                // 与 #pragma ident 类似
            } else if pragma_text.starts_with("simd") {
                // #pragma simd — 向量化指示 (C 等价于 !DIR$ SIMD)
                // 标记下一个循环可安全向量化 (无循环携带依赖)
                self.openmp_pragmas.push((
                    self.file.clone(),
                    line_no,
                    pragma_text.trim().to_string(),
                ));
            } else if pragma_text.starts_with("vector") {
                // #pragma vector always — 强制向量化指示
                self.openmp_pragmas.push((
                    self.file.clone(),
                    line_no,
                    pragma_text.trim().to_string(),
                ));
            } else if pragma_text.starts_with("unroll") {
                // #pragma unroll / #pragma unroll N — 展开指示
                self.openmp_pragmas.push((
                    self.file.clone(),
                    line_no,
                    pragma_text.trim().to_string(),
                ));
            } else if let Some(rest) = pragma_text.strip_prefix("push_macro") {
                // #pragma push_macro("macro_name")
                // 保存当前宏定义到栈, 以便后续 pop_macro 恢复
                let rest = rest.trim();
                if let Some(arg) = rest.strip_prefix("(").and_then(|s| s.strip_suffix(")")) {
                    let arg = arg.trim();
                    // 去除引号
                    let macro_name = if arg.starts_with('"') && arg.ends_with('"') && arg.len() >= 2
                    {
                        &arg[1..arg.len() - 1]
                    } else {
                        arg
                    };
                    if !macro_name.is_empty() {
                        // 保存当前宏定义 (如果存在)
                        let saved = self.macros.get(macro_name).cloned();
                        self.macro_stack
                            .entry(macro_name.to_string())
                            .or_default()
                            .push(saved);
                    }
                }
            } else if let Some(rest) = pragma_text.strip_prefix("pop_macro") {
                // #pragma pop_macro("macro_name")
                // 恢复之前保存的宏定义
                let rest = rest.trim();
                if let Some(arg) = rest.strip_prefix("(").and_then(|s| s.strip_suffix(")")) {
                    let arg = arg.trim();
                    // 去除引号
                    let macro_name = if arg.starts_with('"') && arg.ends_with('"') && arg.len() >= 2
                    {
                        &arg[1..arg.len() - 1]
                    } else {
                        arg
                    };
                    if !macro_name.is_empty() {
                        // 先弹出并释放 `macro_stack` 的借用，再改宏表。
                        let saved_def = self
                            .macro_stack
                            .get_mut(macro_name)
                            .and_then(|stack| stack.pop());
                        if let Some(saved_def) = saved_def {
                            match saved_def {
                                Some(def) => {
                                    // 恢复之前的定义
                                    self.set_macro(macro_name.to_string(), def);
                                    self.note_macro_change();
                                },
                                None => {
                                    // 之前未定义, 现在取消定义
                                    self.remove_macro(macro_name);
                                    self.note_macro_change();
                                },
                            }
                        }
                    }
                }
            }
            // 其他 #pragma 忽略
        } else if let Some(rest) = directive.strip_prefix("error") {
            if self.is_active() {
                let msg = rest.trim();
                self.diags
                    .push(self.err_at("E0203", format!("#error {}", msg), line_no));
            }
        } else if let Some(rest) = directive.strip_prefix("warning") {
            if self.is_active() {
                let msg = rest.trim();
                self.push_warning(self.warn_at("W0200", format!("#warning {}", msg), line_no));
            }
        } else if directive.starts_with("embed") && self.is_active() {
            self.do_embed(directive[5..].trim(), line_no);
        } else if let Some(rest) = directive.strip_prefix("line") {
            // #line number ["filename"]
            // C99 6.10.4: 重映射行号和文件名
            if self.is_active() {
                self.handle_line_directive(rest.trim(), line_no);
            }
        }
        // 忽略未知指令
    }

    fn do_define(&mut self, rest: &str) {
        // #define NAME body  或  #define NAME(args, ...) body
        let rest = rest.trim_start();
        // 提取宏名
        let name_end = rest
            .find(|c: char| !c.is_alphanumeric() && c != '_')
            .unwrap_or(rest.len());
        if name_end == 0 {
            return;
        }
        let name = &rest[..name_end];
        let after_name = &rest[name_end..];

        if after_name.starts_with('(') {
            // function-like macro
            let paren_end = after_name.find(')').unwrap_or(after_name.len());
            let params_str = &after_name[1..paren_end];
            let mut params: Vec<String> = vec![];
            let mut variadic = false;
            let mut gnu_named_variadic = false;
            for s in params_str.split(',') {
                let s = s.trim();
                if s == "..." {
                    variadic = true;
                } else if let Some(va_name) = s.strip_prefix("...") {
                    // ...name 形式
                    variadic = true;
                    if !va_name.is_empty() {
                        params.push(va_name.to_string());
                    }
                } else if s.ends_with("...") && s.len() > 3 {
                    // name... 形式 (GNU): #define F(x...) body(x)
                    variadic = true;
                    gnu_named_variadic = true;
                    params.push(s[..s.len() - 3].trim().to_string());
                } else if !s.is_empty() {
                    params.push(s.to_string());
                }
            }
            // ISO 可变参数 (a, b, ...) 自动映射 __VA_ARGS__；GNU x... 在 body 中直接用参数名
            if variadic && !gnu_named_variadic && !params.iter().any(|p| p == "__VA_ARGS__") {
                params.push("__VA_ARGS__".to_string());
            }
            let body = Self::convert_body_digraphs(after_name[paren_end + 1..].trim());
            self.note_macro_change();
            self.set_macro(
                name.to_string(),
                MacroDef {
                    params: Some(params),
                    body,
                    variadic,
                },
            );
        } else {
            // object-like macro
            let body = Self::convert_body_digraphs(after_name.trim());
            self.note_macro_change();
            self.set_macro(
                name.to_string(),
                MacroDef {
                    params: None,
                    body,
                    variadic: false,
                },
            );
        }
    }

    /// Convert C89 trigraph sequences to their single-character equivalents.
    /// Trigraphs are processed in translation phase 1 (before line splicing).
    /// String and character literals are NOT converted (GCC behavior).
    ///
    /// ??= → #    ??( → [    ??/ → \    ??) → ]
    /// ??' → ^    ??< → {    ??! → |    ??> → }
    /// ??- → ~
    fn convert_trigraphs(s: &str) -> String {
        if !s.contains("??") {
            return s.to_string();
        }
        let bytes = s.as_bytes();
        let mut result = String::with_capacity(s.len());
        let mut i = 0;
        let mut in_string = false;
        let mut in_char = false;
        while i < bytes.len() {
            // Track string literal boundaries
            if bytes[i] == b'"' && !in_char && (i == 0 || bytes[i - 1] != b'\\') {
                in_string = !in_string;
                result.push('"');
                i += 1;
                continue;
            }
            // Track character literal boundaries
            if bytes[i] == b'\'' && !in_string && (i == 0 || bytes[i - 1] != b'\\') {
                in_char = !in_char;
                result.push('\'');
                i += 1;
                continue;
            }
            // Inside string/char literals, pass through unchanged
            if in_string || in_char {
                result.push(bytes[i] as char);
                i += 1;
                continue;
            }
            // Check for trigraph sequences
            if bytes[i] == b'?' && i + 2 < bytes.len() && bytes[i + 1] == b'?' {
                let replacement = match bytes[i + 2] {
                    b'=' => Some('#'),
                    b'(' => Some('['),
                    b'/' => Some('\\'),
                    b')' => Some(']'),
                    b'\'' => Some('^'),
                    b'<' => Some('{'),
                    b'!' => Some('|'),
                    b'>' => Some('}'),
                    b'-' => Some('~'),
                    _ => None,
                };
                if let Some(c) = replacement {
                    result.push(c);
                    i += 3;
                    continue;
                }
            }
            result.push(bytes[i] as char);
            i += 1;
        }
        result
    }

    /// Convert C89 digraphs `%:%:` → `##` and `%:` → `#` in macro bodies,
    /// outside of string/character literals. This enables token paste
    /// and stringize operations using digraph equivalents.
    fn convert_body_digraphs(s: &str) -> String {
        if !s.contains("%:") {
            return s.to_string();
        }
        let bytes = s.as_bytes();
        let mut result = String::with_capacity(s.len());
        let mut i = 0;
        let mut in_string = false;
        let mut in_char = false;
        while i < bytes.len() {
            // Track string literal state
            if bytes[i] == b'"' && !in_char && (i == 0 || bytes[i - 1] != b'\\') {
                in_string = !in_string;
                result.push('"');
                i += 1;
                continue;
            }
            if bytes[i] == b'\'' && !in_string && (i == 0 || bytes[i - 1] != b'\\') {
                in_char = !in_char;
                result.push('\'');
                i += 1;
                continue;
            }
            if in_string || in_char {
                result.push(bytes[i] as char);
                i += 1;
                continue;
            }
            // Check for %:%: digraph (##)
            if bytes[i] == b'%' && i + 1 < bytes.len() && bytes[i + 1] == b':' {
                if i + 3 < bytes.len() && bytes[i + 2] == b'%' && bytes[i + 3] == b':' {
                    result.push_str("##");
                    i += 4;
                    continue;
                }
                // Check for %: digraph (#)
                // Make sure it's not part of %:%: (already handled above)
                result.push('#');
                i += 2;
                continue;
            }
            result.push(bytes[i] as char);
            i += 1;
        }
        result
    }

    fn needs_linux_stddef_bool_fixup(path: &str) -> bool {
        path.ends_with("linux/stddef.h")
    }

    /// GCC 扩展：`#include /absolute/path`（无引号）。
    fn is_absolute_include_path(s: &str) -> bool {
        let s = s.trim();
        s.starts_with('/') || s.starts_with('\\') || (s.len() >= 2 && s.as_bytes()[1] == b':')
    }

    /// 从 `#include` 行剩余部分提取路径（截断空白与 `//` 注释）。
    fn parse_include_path_token(rest: &str) -> &str {
        let rest = rest.trim();
        let end = rest.find("//").unwrap_or(rest.len());
        rest[..end].split_whitespace().next().unwrap_or(rest)
    }

    fn do_include(&mut self, rest: &str, line_no: u32) {
        let rest = rest.trim();
        let (path, is_system) = if let Some(stripped) = rest.strip_prefix('"') {
            let end = stripped.find('"').map(|i| i + 1).unwrap_or(rest.len());
            (&rest[1..end], false)
        } else if let Some(stripped) = rest.strip_prefix('<') {
            let end = stripped.find('>').map(|i| i + 1).unwrap_or(rest.len());
            (&rest[1..end], true)
        } else if Self::is_absolute_include_path(rest) {
            (Self::parse_include_path_token(rest), false)
        } else {
            self.diags.push(self.err_at(
                "E0204",
                "expected \"file\" or <file>".to_string(),
                line_no,
            ));
            return;
        };

        // dcc 内置 intrinsics 头: 拦截 x86intrin.h 系列 (标量模拟实现),
        // 优先于 host GCC 同名头 (后者依赖 dcc 未支持的 SIMD builtin)
        if self.try_include_builtin_intrin(path) {
            return;
        }

        // dcc 内置 C23 标准头: <stdfloat.h> / <stdckdint.h>. 这两个头是**编译器**
        // 提供而非 libc 的, 宿主 gcc < 14 / glibc 不一定有, 故由 dcc 直接注入.
        if self.try_include_builtin_c23_header(path) {
            return;
        }

        // 搜索文件
        let found = self.find_include(path, is_system);
        match found {
            Some(full_path) => self.include_resolved_file(full_path, path, line_no),
            None => {
                self.diags.push(self.err_at(
                    "E0206",
                    format!("include file not found: {}", path),
                    line_no,
                ));
            },
        }
    }

    /// 拦截 x86 intrinsics 头文件, 注入 dcc 内置标量模拟实现.
    /// 命中返回 true (已处理), 未命中返回 false (继续正常搜索).
    fn try_include_builtin_intrin(&mut self, path: &str) -> bool {
        const X86INTRIN_H: &str = include_str!("../../headers/x86intrin.h");
        let name = Path::new(path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(path);
        let text = match name {
            "x86intrin.h" | "immintrin.h" | "emmintrin.h" | "smmintrin.h" | "tmmintrin.h"
            | "shaintrin.h" => X86INTRIN_H,
            _ => return false,
        };
        let key = "<builtin:x86intrin.h>".to_string();
        if self.pragma_once.contains(&key) {
            return true;
        }
        self.pragma_once.insert(key.clone());
        // 内置头也计入依赖闭包 (缓存校验用; 伪路径, cache_deps_fresh 跳过实读)
        self.dep_hashes
            .push((key.clone(), Self::hash_content(X86INTRIN_H)));
        self.include_count += 1;
        self.push_out(&format!("/* #include <{}> (dcc builtin) */\n", name));
        self.process_text(text, &key);
        true
    }

    /// 拦截 dcc 内置的 C23 标准头, 注入内置实现.
    /// 命中返回 true (已处理), 未命中返回 false (继续正常搜索).
    fn try_include_builtin_c23_header(&mut self, path: &str) -> bool {
        // <stdfloat.h>: C23 扩展浮点类型 typedefs (glibc < 2.38 没有).
        const STDFLOAT_H: &str = include_str!("../../headers/stdfloat.h");
        // <stdckdint.h>: C23 检查整数算术, 包 __builtin_{add,sub,mul}_overflow
        // (宿主 gcc < 14 的 include 目录没有该头).
        const STDCKDINT_H: &str = include_str!("../../headers/stdckdint.h");
        let name = Path::new(path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(path);
        let text = match name {
            "stdfloat.h" => STDFLOAT_H,
            "stdckdint.h" => STDCKDINT_H,
            _ => return false,
        };
        let key = format!("<builtin:{}>", name);
        if self.pragma_once.contains(&key) {
            return true;
        }
        self.pragma_once.insert(key.clone());
        // 内置头也计入依赖闭包 (缓存校验用; 伪路径, cache_deps_fresh 跳过实读)
        self.dep_hashes
            .push((key.clone(), Self::hash_content(text)));
        self.include_count += 1;
        self.push_out(&format!("/* #include <{}> (dcc builtin) */\n", name));
        self.process_text(text, &key);
        true
    }

    /// 判断 `#include` 后的原始文本是否已经是 <file> / "file" / 绝对路径。
    /// 是则不必再走宏展开 (避免误展开 `current` 这样的对象宏).
    fn is_parsable_include_path(rest: &str) -> bool {
        let rest = rest.trim();
        if rest.starts_with('"') || rest.starts_with('<') {
            return true;
        }
        Self::is_absolute_include_path(rest)
    }

    /// `#include_next`：从当前头文件所在目录之后继续搜索。
    fn do_include_next(&mut self, rest: &str, line_no: u32) {
        let rest = rest.trim();
        let (path, is_system) = if let Some(stripped) = rest.strip_prefix('"') {
            let end = stripped.find('"').map(|i| i + 1).unwrap_or(rest.len());
            (&rest[1..end], false)
        } else if let Some(stripped) = rest.strip_prefix('<') {
            let end = stripped.find('>').map(|i| i + 1).unwrap_or(rest.len());
            (&rest[1..end], true)
        } else if Self::is_absolute_include_path(rest) {
            (Self::parse_include_path_token(rest), false)
        } else {
            self.diags.push(self.err_at(
                "E0204",
                "expected \"file\" or <file>".to_string(),
                line_no,
            ));
            return;
        };

        match self.find_include_next(path, is_system) {
            Some(full_path) => self.include_resolved_file(full_path, path, line_no),
            None => {
                self.diags.push(self.err_at(
                    "E0206",
                    format!("include_next file not found: {}", path),
                    line_no,
                ));
            },
        }
    }

    /// 将已解析到的头文件内容并入预处理输出。
    ///
    /// 三条路径, 按代价升序:
    /// 1. include-once 守卫快路径: 守卫宏已定义 → 整文件跳过 (等价 #ifndef 为假);
    /// 2. 缓存命中: 依赖闭包逐一重读比对新鲜后直接复用输出 + 宏表;
    /// 3. 正常处理; 仅当未产生任何新诊断时才落缓存 (有 #error/#warning
    ///    头文件不缓存, 避免缓存吞掉诊断)。
    ///
    /// 进程内 `include_content_cache` 是上述路径的前置层: 同 TU 二次
    /// include 同一文件时跳过 `fs::read`/`decode_source`/`hash_content`/
    /// `detect_include_guard`, 文本以 `Arc<IncludeCacheEntry>` 零成本共享。
    fn include_resolved_file(&mut self, full_path: PathBuf, path: &str, line_no: u32) {
        // 每个被包含的文件开一层身份宏记录；弹出时并进父层，所以父条目也知道自己嵌进了
        // 哪些身份宏的值——「本条目能不能被下一个 TU 复用」的判据就在这一条上。
        self.identity_scopes
            .borrow_mut()
            .push(IdentityScope::default());
        self.include_resolved_file_inner(full_path, path, line_no);
        let popped = self.identity_scopes.borrow_mut().pop();
        let mine = match popped {
            Some(scope) => scope,
            None => return,
        };
        if let Some(top) = self.identity_scopes.borrow_mut().last_mut() {
            for (name, hash) in mine.reads {
                match top.reads.iter_mut().find(|(n, _)| *n == name) {
                    Some(slot) => {
                        if slot.1 != hash {
                            top.conflicted = true;
                        }
                    },
                    None => top.reads.push((name, hash)),
                }
            }
            if mine.conflicted {
                top.conflicted = true;
            }
        }
    }

    fn include_resolved_file_inner(&mut self, full_path: PathBuf, path: &str, line_no: u32) {
        self.include_count += 1;
        let canonical = full_path.canonicalize().unwrap_or(full_path.clone());
        let key = canonical.to_string_lossy().to_string();
        // 排障：include 名字 -> 真实路径的解析结果。内核里同名头文件（`conf.h`/`io.h`/
        // `debug.h` …）在不同目录下大量重名，一旦解析错位，症状只是“某个头文件的内容
        // 静默消失”，靠输出 diff 反推极贵。
        if std::env::var_os("DCC_INCLUDE_TRACE").is_some() {
            eprintln!("[inc] lvl={} written={} -> {}", self.include_level, path, key);
        }
        if self.pragma_once.contains(&key) {
            return;
        }
        self.deps.push(full_path.to_string_lossy().into_owned());
        self.deps_seen
            .borrow_mut()
            .insert(full_path.to_string_lossy().into_owned());

        // 进程内 include 内容缓存: 命中时复用 (text, content_hash, guard),
        // 未命中时读取磁盘并填充缓存。Arc 包裹允许多处 include 共享同一份
        // 底层文本, 克隆条目只增加引用计数。
        let entry = if let Some(cached) = self.include_content_cache.get(&key) {
            Arc::clone(cached)
        } else {
            let bytes = match fs::read(&full_path) {
                Ok(b) => b,
                Err(e) => {
                    self.diags.push(self.err_at(
                        "E0205",
                        format!("cannot read {}: {}", path, e),
                        line_no,
                    ));
                    return;
                },
            };
            let text: Arc<str> = Arc::from(decode_source(&bytes));
            let content_hash = Self::hash_content(&text);
            let guard = Self::detect_include_guard(&text);
            let arc = Arc::new(IncludeCacheEntry {
                text,
                content_hash,
                guard,
            });
            self.include_content_cache
                .insert(key.clone(), Arc::clone(&arc));
            arc
        };

        let text = entry.text.clone();
        let content_hash = entry.content_hash;
        let cached_guard = entry.guard.clone();
        // 记录自身依赖 (含后续守卫/缓存命中路径): 父文件的依赖闭包
        // 必须包含子文件本身, 否则子文件变更时父条目无法失效
        self.dep_hashes.push((key.clone(), content_hash));
        self.dep_hash_seen.borrow_mut().insert(key.clone());

        // include-once 守卫快路径: 记住 (content_hash, 守卫宏名),
        // hash 匹配才有效; 守卫宏已定义时跳过全部预处理。
        // 直接采用缓存条目中的预计算 guard, 避免二次扫描同一文本。
        let guard = match self.once_guard.get(&key) {
            Some((h, g)) if *h == content_hash => g.clone(),
            _ => {
                let g = cached_guard;
                self.once_guard
                    .insert(key.clone(), (content_hash, g.clone()));
                g
            },
        };
        if let Some(g) = &guard {
            if self.macros.contains_key(g) {
                return;
            }
        }

        // 全局类型注册表: 检查缓存
        //
        // 【只对主文件直接 include 的那一层建条目】。一个条目的内容是「该文件连同全部
        // 嵌套 include 的展开结果」，逐层都写的话写盘量是 O(文件大小 × 嵌套深度)：实测
        // 冷读 `net/core/skbuff.c`（输出 7.3 MB）新增 5964 个条目、缓存一次涨 **408 MB**
        // （58 倍放大），而这些深层条目基本没人读：回放深度 1 的条目时嵌套部分已经内嵌
        // 在里面，而 include guard 又保证同一文件一个 TU 内只展开一次。顺带省下的是
        // `hash_macro_state()`（每次 include 都要排序+哈希全部宏）与整张宏表的 clone。
        let owner_level = self.include_level;
        let bool_fixup = Self::needs_linux_stddef_bool_fixup(path);
        // linux/stddef.h 定义 enum { false = 0, true = 1 }；若 stdbool.h
        // 已将 false/true 宏化，预处理会把它变成非法的 0 = 0。
        let skip_cache =
            bool_fixup && (self.macros.contains_key("false") || self.macros.contains_key("true"));
        let cache_path = if owner_level == 0 && !skip_cache {
            let macro_hash = self.hash_macro_state();
            self.get_cache_path(&canonical, content_hash, macro_hash)
        } else {
            None
        };

        if let Some(ref cp) = cache_path {
            if !skip_cache {
                if let Some((
                    cached_output,
                    cached_macros,
                    cached_removed,
                    cached_deps,
                    counter_delta,
                    cached_line_spans,
                    cached_identity,
                    cached_pack,
                )) = self.load_from_cache(cp)
                {
                    // 依赖新鲜度校验: 任一依赖文件变更即 miss (重处理)
                    // 身份宏读数校：条目记的几条读数必须仍等于本轮定义指纹——跳 TU 复用
                    // 能不能用就判在这里（没记任何读数的条目自然总是可复用）。
                    // pack 栈入栈状态须一致: push/pop 的净效果依赖进入时的栈，
                    // 不同则回放会算出与冷编译不同的对齐。
                    if self.cache_deps_fresh(&cached_deps)
                        && self.identity_reads_match(&cached_identity)
                        && cached_pack.entry_stack == self.pack_stack
                    {
                        // 缓存命中: 直接使用缓存的预处理输出和宏
                        self.push_out(&format!("/* #include \"{}\" (cached) */\n", path));
                        self.deps.push(full_path.to_string_lossy().into_owned());
                        self.deps_seen
                            .borrow_mut()
                            .insert(full_path.to_string_lossy().into_owned());
                        // 回填传递依赖: 父条目依赖闭包完整 + -MD 依赖更完整
                        for (dpath, dhash) in &cached_deps {
                            if self.dep_hash_seen.borrow_mut().insert(dpath.clone()) {
                                self.dep_hashes.push((dpath.clone(), *dhash));
                            }
                            if self.deps_seen.borrow_mut().insert(dpath.clone()) {
                                self.deps.push(dpath.clone());
                            }
                        }
                        // 记录缓存回放的映射区间（近似：嵌套 include 映射到外层头文件）
                        // 注意: out_start 必须在 push_out(&cached_output) 之前取值,
                        // 否则区间起点被推迟整个缓存内容长度, 头文件全部行落在
                        // line_map 缝隙中, 诊断与 asm 警告无法映射回源文件行号。
                        let cached_out_start = self.out_lines + 1; // 跳过 include 注释行
                        self.push_out(&cached_output);
                        if !cached_line_spans.is_empty() {
                            // 缓存携带精确子区间: 相对偏移还原为绝对输出行号,
                            // 使头文件内 (含嵌套 include) 的每一行都能映射回源位置
                            for (rel_out_start, file, src_start, count) in cached_line_spans {
                                if count > 0 {
                                    self.line_map.push(LineSpan {
                                        out_start: cached_out_start + rel_out_start,
                                        file,
                                        src_start,
                                        count,
                                    });
                                }
                            }
                        } else {
                            // 旧缓存 (无子区间): 回退到粗粒度区间
                            let cached_lines = cached_output.matches('\n').count() as u32;
                            if cached_lines > 0 {
                                self.line_map.push(LineSpan {
                                    out_start: cached_out_start,
                                    // 用绝对路径而非 #include 参数, 使下游
                                    // enrich_diags 能定位磁盘文件并 clamp 行号.
                                    file: Self::normalize_source_path(&full_path),
                                    src_start: 1,
                                    count: cached_lines,
                                });
                            }
                        }
                        // 回放宏变更集: 先删后插。缓存条目记录了处理期间
                        // #undef 的宏和被重新定义/新增的宏; 只回放新增会
                        // 丢失覆盖定义 (如 stddef.h 覆盖内置 NULL)
                        for name in &cached_removed {
                            self.remove_macro(name);
                            self.note_macro_change();
                        }
                        for (name, def) in cached_macros {
                            self.set_macro(name, def);
                            self.note_macro_change();
                        }
                        // 本条输出嵌进了哪些身份宏的值：并入本层，让父条目也继承这条依赖。
                        self.adopt_identity_reads(&cached_identity);
                        // 回放 __COUNTER__ 消耗量, 使后续展开的计数器与冷缓存运行一致
                        self.counter = self.counter.wrapping_add(counter_delta);
                        // 回放 #pragma pack 事件: 头文件文本没有被重新扫描, 其中的
                        // pack 指令只能靠这里补进 pack_history, 否则 packed 结构体
                        // 会按默认对齐布局 (见 PackCacheData 注释)。
                        for (rel, pack) in cached_pack.events {
                            self.record_pack_event(cached_out_start + rel, pack);
                        }
                        self.pack_stack = cached_pack.exit_stack;
                        return;
                    }
                }
            }
        }

        // 缓存未命中: 正常处理
        self.push_out(&format!("/* #include \"{}\" */\n", path));
        let saved_base = self.base_dir.clone();
        let saved_out_len = self.out.len();
        // 保存父文件的 system_header 状态, 进入 include 时按路径自动检测;
        // 退出时恢复父文件状态, 防止 system_header 标记泄漏到父文件
        let saved_system_header = self.system_header;
        if self.is_system_path(&full_path) {
            self.system_header = true;
        }
        // 记录处理前的 line_map / 输出行数, 用于收集本头文件产生的子区间
        let line_map_before = self.line_map.len();
        let out_lines_before = self.out_lines;
        // 记录处理前的 pack 栈/历史长度: 处理期间新增的 pack 事件要相对化后落缓存,
        // 命中时才能按新的输出起点回放 (行号相对头文件首行输出)。
        let pack_stack_before = self.pack_stack.clone();
        let pack_hist_before = self.pack_history.len();
        // 开一条宏变更日志代替「clone 整张宏表」：只记录处理期间被改过的宏名
        // 及其首次改前值，结束时再按名字取当前值求差集。变更集必须覆盖
        // 新增 + 重新定义 + #undef 删除；只记新增会丢失覆盖定义 — 如 stddef.h
        // 把内置 NULL 重新定义为内核版，热缓存运行若不回放，后续展开仍用
        // 内置版本，输出与冷运行不一致。
        if cache_path.is_some() {
            self.begin_macro_log();
        }
        let logging_macros = cache_path.is_some();
        // 记录处理前 __COUNTER__ 值, 用于计算本头文件的计数器消耗量
        let counter_before = self.counter;
        let saved_false = if bool_fixup { self.remove_macro("false") } else { None };
        let saved_true = if bool_fixup { self.remove_macro("true") } else { None };
        if bool_fixup {
            self.note_macro_change();
        }
        let diags_before = self.diags.len();
        // 记录依赖闭包起点, 用于提取本次处理期间的传递依赖
        let deps_before = self.dep_hashes.len();
        self.base_dir = full_path.parent().unwrap_or(Path::new(".")).to_path_buf();
        // __INCLUDE_LEVEL__: 进入 include 时自增, 退出时自减
        self.include_level += 1;
        self.include_count += 1;
        self.process_text(&text, &full_path.to_string_lossy());
        self.include_level -= 1;
        if let Some(def) = saved_false {
            self.set_macro("false".to_string(), def);
            self.note_macro_change();
        }
        if let Some(def) = saved_true {
            self.set_macro("true".to_string(), def);
            self.note_macro_change();
        }
        self.base_dir = saved_base;
        // 恢复父文件的 system_header 状态
        self.system_header = saved_system_header;
        // 只有本层开了日志才弹栈，否则会弹掉父层的帧。
        let macro_change_log = if logging_macros {
            self.end_macro_log()
        } else {
            FastStrMap::default()
        };

        // 保存到缓存 (仅保存该头文件新增的宏, 避免冗余和状态污染);
        // 产生诊断的头文件不落缓存, 下次运行重新处理并重新报诊断
        if let Some(ref cp) = cache_path {
            if !skip_cache && self.diags.len() == diags_before {
                let new_output = self.out[saved_out_len..].to_string();
                // 变更集: 值被改变或新增的宏 (新增 + 重新定义)
                let mut header_macros: FastStrMap<MacroDef> = FastStrMap::default();
                // 变更集: 处理期间被 #undef 删除的宏, 命中时必须回放删除
                let mut removed_macros: Vec<String> = Vec::new();
                for (name, prev) in macro_change_log {
                    match self.macros.get(&name) {
                        Some(cur) => {
                            if prev.as_ref().is_none_or(|p| !Self::macro_def_eq(p, cur)) {
                                header_macros.insert(name, cur.clone());
                            }
                        },
                        None => {
                            if prev.is_some() {
                                removed_macros.push(name);
                            }
                        },
                    }
                }
                // 本次处理期间新增的依赖闭包: 自身 + 嵌套 include
                // (含嵌套缓存命中回填的传递依赖), 按路径去重后写入
                let mut dep_closure: Vec<(String, u64)> = vec![(key.clone(), content_hash)];
                dep_closure.extend(self.dep_hashes[deps_before..].iter().cloned());
                let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
                dep_closure.retain(|(p, _)| seen.insert(p.clone()));
                let counter_delta = self.counter.wrapping_sub(counter_before);
                // 收集本次处理期间新增的 line_map 区间并相对化:
                // 回放时以注释行后的行号为基准还原, 供诊断/asm 警告精确定位
                let cached_line_spans: Vec<(u32, String, u32, u32)> = self.line_map
                    [line_map_before..]
                    .iter()
                    .map(|ls| {
                        (
                            ls.out_start.saturating_sub(out_lines_before + 1),
                            ls.file.clone(),
                            ls.src_start,
                            ls.count,
                        )
                    })
                    .collect();
                // 本层的身份宏读数； conflicted（同一名字读到过两个值）时不落缓存。
                let Some(identity_reads) = self.take_identity_for_save() else {
                    return;
                };
                // 处理期间的 pack 事件相对化到「头文件首行输出」, 命中回放时
                // 用 cached_out_start + rel 还原; 退出栈整份保存以恢复 push/pop 深度。
                let pack_cache = PackCacheData {
                    entry_stack: pack_stack_before,
                    events: self.pack_history[pack_hist_before..]
                        .iter()
                        .map(|(line, pack)| (line.saturating_sub(out_lines_before + 1), *pack))
                        .collect(),
                    exit_stack: self.pack_stack.clone(),
                };
                self.save_to_cache(
                    cp,
                    &new_output,
                    &header_macros,
                    &removed_macros,
                    &dep_closure,
                    counter_delta,
                    &cached_line_spans,
                    &identity_reads,
                    &pack_cache,
                );
            }
        }
    }

    /// 检查给定路径是否位于系统搜索路径 (-isystem) 或标准系统目录下.
    /// 用于自动将来自系统路径的头文件标记为 system header, 抑制警告.
    fn is_system_path(&self, file_path: &Path) -> bool {
        let canonical = file_path
            .canonicalize()
            .unwrap_or_else(|_| file_path.to_path_buf());
        // 检查 -isystem 路径
        for dir in &self.system_paths {
            let dir_canon = dir.canonicalize().unwrap_or_else(|_| dir.clone());
            if canonical.starts_with(&dir_canon) {
                return true;
            }
        }
        // 检查标准系统目录
        let system_dirs = [
            "/usr/local/include",
            "/usr/include",
            "/usr/include/x86_64-linux-gnu",
            "/usr/include/aarch64-linux-gnu",
        ];
        for dir in &system_dirs {
            let dir_path = Path::new(dir);
            if let Ok(dir_canon) = dir_path.canonicalize() {
                if canonical.starts_with(&dir_canon) {
                    return true;
                }
            }
        }
        // 检查 GCC 内置 include 路径
        for dir in host_gcc_include_dirs() {
            let dir_canon = dir.canonicalize().unwrap_or_else(|_| dir.clone());
            if canonical.starts_with(&dir_canon) {
                return true;
            }
        }
        false
    }

    /// 构造与 `find_include` 一致的搜索目录序列。
    fn include_search_dirs(&self, is_system: bool) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        if !is_system {
            dirs.push(self.base_dir.clone());
            // -iquote 路径仅用于引号包含
            dirs.extend(self.quote_paths.iter().cloned());
        }
        dirs.extend(self.include_paths.iter().cloned());
        dirs.extend(self.system_paths.iter().cloned());
        // GCC 内建 include 路径必须在系统路径之前，确保 stdarg.h 等头文件
        // 来自 GCC 工具链而非系统，这样 __gnuc_va_list 等内建类型才能被正确定义
        dirs.extend(host_gcc_include_dirs().iter().cloned());
        for d in [
            "/usr/local/include",
            "/usr/include",
            "/usr/include/x86_64-linux-gnu",
            "/usr/include/aarch64-linux-gnu",
        ] {
            dirs.push(PathBuf::from(d));
        }
        for d in [
            "/usr/include/linux",
            "/usr/include/asm",
            "/usr/include/asm-generic",
        ] {
            dirs.push(PathBuf::from(d));
        }
        // -idirafter 路径在最后
        dirs.extend(self.after_paths.iter().cloned());
        dirs
    }

    /// `#include_next`：跳过当前文件所在目录及之前的搜索路径。
    fn find_include_next(&self, name: &str, is_system: bool) -> Option<PathBuf> {
        let name = name.trim();
        let dirs = self.include_search_dirs(is_system);
        let cur = self
            .base_dir
            .canonicalize()
            .unwrap_or_else(|_| self.base_dir.clone());

        // 找到当前头文件目录在搜索列表中的位置，从其之后开始找
        let mut start = 0;
        for (i, dir) in dirs.iter().enumerate() {
            let d = dir.canonicalize().unwrap_or_else(|_| dir.clone());
            if d == cur {
                start = i + 1;
                break;
            }
        }
        // 若当前目录不在列表中，仍从列表头部找，但跳过等于 cur 的目录
        for dir in dirs.iter().skip(start) {
            let d = dir.canonicalize().unwrap_or_else(|_| dir.clone());
            if d == cur {
                continue;
            }
            let p = dir.join(name);
            if p.exists() {
                return Some(p);
            }
        }
        None
    }

    fn find_include(&self, name: &str, is_system: bool) -> Option<PathBuf> {
        let name = name.trim();
        // 键必须含 `base_dir`：引号包含按**包含者所在目录**解析（`find_include_uncached`
        // 第 1 步就是 `base_dir.join(name)`），而 base_dir 随下降进头文件而变。漏掉
        // base_dir 时，第一个解析结果会被后续所有同名 include 复用 ——
        // 实测 `wl12xx/main.c`：`wlcore/wlcore_i.h` 先 `#include "conf.h"`（解析成
        // `wlcore/conf.h`，种下键 `("conf.h", false)`），随后 `wl12xx/wl12xx.h` 与
        // main.c 自己的 `#include "conf.h"` 全部命中该键 ⇒ 拿到 **wlcore** 的 conf.h，
        // 其守卫 `__CONF_H__` 早已定义 ⇒ 整文件跳过。于是 `wl12xx/conf.h` 里的
        // `enum wl12xx_sg_params` / `struct wl12xx_conf_rf` 全不见了，`wl12xx_conf` 的
        // `[WL12XX_CONF_SG_…]` designator 退化成 `Expr::Ident`，报
        // `error[E1006]: global initializer … not a supported constant expression`。
        // 冷缓存必现、热缓存不现：命中缓存时不下降进嵌套头，种子顺序变了。
        let key = (self.base_dir.clone(), name.to_string(), is_system);
        if let Some(cached) = self.include_cache.borrow().get(&key) {
            return cached.clone();
        }
        let result = self.find_include_uncached(name, is_system);
        self.include_cache.borrow_mut().insert(key, result.clone());
        result
    }

    fn find_include_uncached(&self, name: &str, is_system: bool) -> Option<PathBuf> {
        // 0. 绝对路径（GCC: #include /path/to/header）
        let abs = Path::new(name);
        if abs.is_absolute() {
            if abs.exists() {
                return Some(abs.to_path_buf());
            }
            return None;
        }
        // 1. 相对当前文件 (仅 "file" 形式)
        if !is_system {
            let p = self.base_dir.join(name);
            if p.exists() {
                return Some(p);
            }
        }
        // 2. -iquote 路径 (仅用于 "file" 形式的引号包含)
        if !is_system {
            for dir in &self.quote_paths {
                let p = dir.join(name);
                if p.exists() {
                    return Some(p);
                }
            }
        }
        // 3. 用户 -I 路径
        for dir in &self.include_paths {
            let p = dir.join(name);
            if p.exists() {
                return Some(p);
            }
        }
        // 4. 系统 -isystem 路径
        for dir in &self.system_paths {
            let p = dir.join(name);
            if p.exists() {
                return Some(p);
            }
        }
        // 5. GCC 内建 include 路径（必须在系统路径之前）
        for dir in host_gcc_include_dirs() {
            let p = dir.join(name);
            if p.exists() {
                return Some(p);
            }
        }
        // 6. 标准系统路径 (含多架构支持)
        let system_dirs = [
            "/usr/local/include",
            "/usr/include",
            // Debian/Ubuntu 多架构路径
            "/usr/include/x86_64-linux-gnu",
            "/usr/include/aarch64-linux-gnu",
        ];
        for dir in &system_dirs {
            let p = Path::new(dir).join(name);
            if p.exists() {
                return Some(p);
            }
        }
        // 6. GCC 内建 include（stddef.h/stdbool.h 等；优先于 linux UAPI 同名头）
        for dir in host_gcc_include_dirs() {
            let p = dir.join(name);
            if p.exists() {
                return Some(p);
            }
        }
        // 7. Linux 内核 UAPI 路径（仅当标准/GCC 头不存在时）
        let kernel_dirs = [
            "/usr/include/linux",
            "/usr/include/asm",
            "/usr/include/asm-generic",
        ];
        for dir in &kernel_dirs {
            let p = Path::new(dir).join(name);
            if p.exists() {
                return Some(p);
            }
        }
        // 8. -idirafter 路径: 在所有其他路径之后搜索
        for dir in &self.after_paths {
            let p = dir.join(name);
            if p.exists() {
                return Some(p);
            }
        }
        None
    }

    /// 解析 #embed 的字节列表参数: "1, 2, 0x03" → [1, 2, 3]
    fn parse_embed_bytes(s: &str) -> Vec<u8> {
        s.split(',')
            .map(|t| t.trim())
            .filter(|t| !t.is_empty())
            .filter_map(|t| {
                // 同一真源: `#embed` 参数字面量也按 [lex.icon] 的全部记法取
                crate::cpp::const_text::parse_integer_literal_text(t).map(|x| (x & 0xFF) as u8)
            })
            .collect()
    }

    /// C23 #embed: 嵌入文件内容为逗号分隔的整数字节值
    fn do_embed(&mut self, args: &str, line_no: u32) {
        let args = args.trim();
        // 提取文件名: 以 "file" 或 <file> 开头
        let (path, rest) = if let Some(stripped) = args.strip_prefix('"') {
            let end = stripped.find('"').map(|i| i + 1).unwrap_or(args.len());
            (&args[1..end], args[end + 1..].trim())
        } else if let Some(stripped) = args.strip_prefix('<') {
            let end = stripped.find('>').map(|i| i + 1).unwrap_or(args.len());
            (&args[1..end], args[end + 1..].trim())
        } else {
            self.diags.push(self.err_at(
                "E0207",
                "expected \"file\" or <file> for #embed".to_string(),
                line_no,
            ));
            return;
        };
        // 解析可选参数: limit(N) / prefix(...) / suffix(...) / if_empty(...)
        // 标准形式为 limit(N), 也接受 GCC 兼容的裸 `(limit(N))` 包裹形式
        let mut limit = None;
        let mut prefix: Vec<u8> = vec![];
        let mut suffix: Vec<u8> = vec![];
        let mut if_empty: Vec<u8> = vec![];
        let mut rest = rest;
        loop {
            rest = rest.trim_start();
            if rest.is_empty() {
                break;
            }
            // 跳过前导括号 (兼容 `(limit(4))`)
            if rest.starts_with('(') {
                rest = rest[1..].trim_start();
            }
            let mut matched = false;
            for kw in ["limit", "prefix", "suffix", "if_empty"] {
                if let Some(after_kw) = rest.strip_prefix(kw) {
                    let after_kw = after_kw.trim_start();
                    if let Some(kw_body) = after_kw.strip_prefix('(') {
                        if let Some(close) = kw_body.find(')') {
                            let arg = kw_body[..close].trim();
                            match kw {
                                "limit" => limit = arg.parse::<usize>().ok(),
                                "prefix" => prefix = Self::parse_embed_bytes(arg),
                                "suffix" => suffix = Self::parse_embed_bytes(arg),
                                _ => if_empty = Self::parse_embed_bytes(arg),
                            }
                            rest = after_kw[close + 2..].trim_start();
                            // 跳过结尾括号
                            if rest.starts_with(')') {
                                rest = rest[1..].trim_start();
                            }
                            matched = true;
                            break;
                        }
                    }
                }
            }
            if !matched {
                break;
            }
        }
        // 搜索文件 (与 #include 相同逻辑)
        match self.find_include(path, args.starts_with('<')) {
            Some(full_path) => {
                match std::fs::read(&full_path) {
                    Ok(bytes) => {
                        // C23: prefix + 文件内容(截断至 limit) + suffix;
                        // 文件为空时以 if_empty 代替文件内容
                        let mut data: Vec<u8> =
                            Vec::with_capacity(bytes.len() + prefix.len() + suffix.len());
                        data.extend_from_slice(&prefix);
                        let max = limit.unwrap_or(bytes.len()).min(bytes.len());
                        if bytes.is_empty() {
                            data.extend_from_slice(&if_empty);
                        } else {
                            data.extend_from_slice(&bytes[..max]);
                        }
                        data.extend_from_slice(&suffix);
                        for (i, &b) in data.iter().enumerate() {
                            if i > 0 {
                                self.push_out(", ");
                            }
                            self.push_out(&b.to_string());
                        }
                    },
                    Err(_) => {
                        // #embed 空文件或无文件: 不输出任何内容
                    },
                }
            },
            None => {
                // 找不到文件: 输出空 (C23 标准中 #embed 找不到文件为未定义行为)
                // #embed "file" limit(0) 总是有效
                self.diags.push(self.err_at(
                    "E0208",
                    format!("embed file not found: {}", path),
                    line_no,
                ));
            },
        }
    }

    /// 处理 #line 指令: 重映射行号和文件名
    /// 语法: #line number ["filename"]
    /// C99 6.10.4: 后续行的行号从 number 开始，文件名变为 filename (若提供)
    fn handle_line_directive(&mut self, rest: &str, line_no: u32) {
        let rest = rest.trim();
        // 解析行号
        let mut parts = rest.splitn(2, |c: char| c.is_whitespace());
        let num_str = parts.next().unwrap_or("");
        match num_str.parse::<u32>() {
            Ok(n) => {
                if n == 0 {
                    self.diags.push(self.err_at(
                        "E0203",
                        "#line number must be positive".to_string(),
                        line_no,
                    ));
                    return;
                }
                // 记录行号重映射: 从下一行开始, 行号变为 n
                // line_no 是当前 #line 指令所在的物理行
                // 下一行的物理行号是 line_no + 1, 其逻辑行号应为 n
                // 文件名只影响 `self.file`（诊断/DWARF/`-E` 标记的归属），
                // 行号重映射只记 (触发物理行, 逻辑行)。
                let remainder = parts.next().unwrap_or("").trim();
                if let Some(stripped) = remainder.strip_prefix('"') {
                    if let Some(end) = stripped.find('"') {
                        self.file = stripped[..end].to_string();
                    }
                }
                // 记录重映射: (触发物理行号, 重映射后的行号)
                // 对于物理行 line_no + 1, 其逻辑行号为 n
                self.line_remap = Some((line_no, n));
                // 同时更新 cur_line 以保持 __LINE__ 在非展开路径的一致性
                self.cur_line = n.saturating_sub(1);
            },
            Err(_) => {
                self.diags.push(self.err_at(
                    "E0203",
                    format!("invalid #line argument: {}", num_str),
                    line_no,
                ));
            },
        }
    }

    /// 处理 GNU 行标记: `# <num> ["file"] [flags]`。
    ///
    /// 语义与 `#line <num> ["file"]` 相同（下一行就是 `num` 行）。GCC 的扩展是
    /// 允许 `num == 0`：`-E` 输出开头的 `# 0 "a.c"` / `# 0 "<built-in>"` 这类
    /// 伪标记，C 标准只允许正数（C11 6.10.4p3）。
    fn handle_linemarker(&mut self, rest: &str, line_no: u32) {
        let rest = rest.trim();
        let mut parts = rest.splitn(2, |c: char| c.is_whitespace());
        let num_str = parts.next().unwrap_or("");
        let Ok(n) = num_str.parse::<u32>() else {
            // 数字打头但不是合法标记（如 `# 1abc`）：按未知指令忽略，不诊断。
            return;
        };
        let remainder = parts.next().unwrap_or("").trim();
        let filename = remainder
            .strip_prefix('"')
            .and_then(|stripped| stripped.find('"').map(|end| stripped[..end].to_string()));
        if let Some(f) = &filename {
            self.file = f.clone();
        }
        // `# 0` 只标注伪文件；紧接着就会有真正的 `# 1 "real.c"`。不为它建
        // 重映射，否则下一行会被折成 0 号行。
        if n == 0 {
            return;
        }
        self.line_remap = Some((line_no, n));
        self.cur_line = n.saturating_sub(1);
    }

    /// 应用 #line 行号重映射: 给定物理行号, 返回重映射后的逻辑行号
    /// 查找最近的 #line 指令, 计算偏移: 逻辑行号 = 重映射行号 + (物理行号 - 触发行号 - 1)
    fn apply_line_remapping(&self, phys_line: u32) -> u32 {
        match self.line_remap {
            // 重映射从「触发行的下一行」开始生效。
            Some((trigger, mapped)) if phys_line > trigger => mapped + (phys_line - trigger - 1),
            // 没有重映射（或问的是触发行本身），返回原始物理行号。
            _ => phys_line,
        }
    }

    /// 处理 #pragma pack() / pack(n) / pack(push[,n]) / pack(pop[,n])
    ///
    /// 栈顶元素代表当前生效的 packing 对齐 (None=默认 8)。
    /// 后续记录的 packing 值可被 struct 布局查询 (cdecl/ext_abi 兼容)。
    /// `line_no` 是 _Pragma / 直接 #pragma 所在源行号; 若为 0 则
    /// 自动使用 self.count_out_lines() (适用于直接 #pragma 的常见情形)
    fn handle_pragma_pack(&mut self, text: &str, line_no: u32) {
        let text = text.trim();
        // 去掉包裹的括号
        let inner = text.trim_start_matches('(').trim_end_matches(')').trim();
        let new_pack: Option<usize>;
        if inner.is_empty() {
            // #pragma pack(): 恢复默认
            if let Some(top) = self.pack_stack.last_mut() {
                *top = None;
            }
            new_pack = None;
        } else {
            // 拆分 token
            let mut parts = inner.split(',').map(|p| p.trim());
            let first = parts.next().unwrap_or("");
            if first == "push" {
                // 复制当前对齐再压栈
                let current = self.pack_stack.last().copied().flatten();
                let n = parts.next().and_then(|s| s.parse::<usize>().ok());
                // 如果 push 给了对齐, 优先级: 显式 n > 当前对齐
                let pushed = n.or(current);
                self.pack_stack.push(pushed);
                new_pack = pushed;
            } else if first == "pop" {
                // 弹出栈顶
                if self.pack_stack.len() > 1 {
                    self.pack_stack.pop();
                }
                new_pack = self.pack_stack.last().copied().flatten();
            } else if let Ok(n) = first.parse::<usize>() {
                // #pragma pack(n): 仅修改当前层
                if let Some(top) = self.pack_stack.last_mut() {
                    *top = Some(n);
                }
                new_pack = Some(n);
            } else {
                return; // 未识别的 pack 形式, 不记录
            }
        }
        // 记录到 pack_history, 供 parser 按位置查询
        // out_line 是当前输出 (预处理后) 的行号, 与 parser 的 lex.line 对齐
        let current_out_line = if line_no > 0 { line_no } else { self.count_out_lines() };
        self.record_pack_event(current_out_line, new_pack);
    }

    /// 把一条 pack 变更记入 `pack_history`（按行号去重/覆盖规则）。
    ///
    /// 冷编译与缓存回放共用同一口径:
    /// 1. 行号严格递增 → 正常记录;
    /// 2. 同行号但新值为 None (pack 重置) → 覆盖前一条, 解决
    ///    `#pragma pack(1)` 与 `#pragma pack()` 之间无输出导致重置被丢弃
    ///    (如 ACPI 头文件);
    /// 3. 值未变化 → 不记。
    fn record_pack_event(&mut self, current_out_line: u32, new_pack: Option<usize>) {
        if self.pack_history.last().map(|(_, p)| *p) == Some(new_pack) {
            return;
        }
        let prev_last = self.pack_history.last().map(|(l, _)| *l).unwrap_or(0);
        if current_out_line > prev_last || (current_out_line == prev_last && new_pack.is_none()) {
            // 同行号重置: 覆盖前一条 (pack(1) → 等效为无操作)
            if current_out_line == prev_last {
                if let Some(last) = self.pack_history.last_mut() {
                    *last = (current_out_line, new_pack);
                }
            } else {
                self.pack_history.push((current_out_line, new_pack));
            }
        }
    }

    /// 公开接口: 获取当前 packing 对齐 (供 codegen struct 布局使用)
    pub fn current_pack(&self) -> Option<usize> {
        self.pack_stack.last().copied().flatten()
    }

    /// 取出 pack_history (移动所有权) 供外部使用
    pub fn take_pack_history(&mut self) -> Vec<(u32, Option<usize>)> {
        std::mem::take(&mut self.pack_history)
    }

    /// 取出 weak_symbols (移动所有权) 供外部使用
    pub fn take_weak_symbols(&mut self) -> HashSet<String> {
        std::mem::take(&mut self.weak_symbols)
    }

    /// 反转义字符串 (用于 _Pragma 操作符)
    ///
    /// 转义表不在这里复制 —— 走 [`crate::cpp::const_text::decode_string_escapes`] 真源。
    /// 旧实现是第七份手写 `match`: 把字节当 `char` 直接 push (非 ASCII 字节变 Latin-1
    /// 乱码), 且 `\x` 硬截 2 位 / 不认 `\a \b \f \v` 之外的部分形态。
    pub fn unescape_string(raw: &str) -> String {
        let bytes = crate::cpp::const_text::decode_string_escapes(raw);
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// 处理 #pragma STDC FENV_ACCESS / FP_CONTRACT / CX_LIMITED_RANGE
    /// 这三个 C99 标准 STDC pragma 都以 `ON` / `OFF` / `DEFAULT`
    /// 三个状态中之一为参数, dcc 将状态记录到 Program 语义选项:
    /// * FENV_ACCESS: ON/DEFAULT 开启, OFF 关闭
    /// * FP_CONTRACT: ON 允许收缩 `a*b+c`, OFF/DEFAULT 禁止
    /// * CX_LIMITED_RANGE: ON 允许有限范围 complex 公式, OFF/DEFAULT
    ///   保持保守公式
    ///
    /// 未知状态值 (`MAYBE` 等) 发出 W0001 警告, 避免静默拼写错误
    /// 污染语义状态.
    ///
    /// `line_no` 是 `_Pragma` / 直接 `#pragma` 所在源行号; 直接
    /// `#pragma` 调用时由 `process_directive` 传 0, 此处自动取
    /// `self.cur_line`.
    fn handle_pragma_stdc(&mut self, text: &str, line_no: u32) {
        let text = text.trim();
        let parts: Vec<&str> = text.split_whitespace().collect();
        if parts.len() < 2 {
            return;
        }
        let kind = parts[0];
        let state_raw = parts[1];
        let state = state_raw.to_uppercase();
        let line = if line_no == 0 { self.cur_line.max(1) } else { line_no };
        if kind.eq_ignore_ascii_case("FENV_ACCESS") {
            match state.as_str() {
                "ON" | "DEFAULT" => self.fenv_access = true,
                "OFF" => self.fenv_access = false,
                _ => {
                    self.push_warning(self.warn_at(
                        "W0001",
                        format!(
                            "unknown STDC FENV_ACCESS state `{}`; \
                                 expected ON, OFF, or DEFAULT",
                            state_raw
                        ),
                        line,
                    ));
                },
            }
        } else if kind.eq_ignore_ascii_case("FP_CONTRACT") {
            match state.as_str() {
                "ON" => self.fp_contract = true,
                "OFF" | "DEFAULT" => self.fp_contract = false,
                _ => {
                    self.push_warning(self.warn_at(
                        "W0001",
                        format!(
                            "unknown STDC FP_CONTRACT state `{}`; \
                                 expected ON, OFF, or DEFAULT",
                            state_raw
                        ),
                        line,
                    ));
                },
            }
        } else if kind.eq_ignore_ascii_case("CX_LIMITED_RANGE") {
            match state.as_str() {
                "ON" => self.cx_limited_range = true,
                "OFF" | "DEFAULT" => self.cx_limited_range = false,
                _ => {
                    self.push_warning(self.warn_at(
                        "W0001",
                        format!(
                            "unknown STDC CX_LIMITED_RANGE state `{}`; \
                                 expected ON, OFF, or DEFAULT",
                            state_raw
                        ),
                        line,
                    ));
                },
            }
        }
    }

    /// 处理 #pragma GCC diagnostic
    fn handle_gcc_diagnostic(&mut self, text: &str, _line_no: u32) {
        let text = text.trim();
        if text.starts_with("push") {
            self.diag_stack.push(self.diag_state.clone());
        } else if text.starts_with("pop") {
            if let Some(prev) = self.diag_stack.pop() {
                self.diag_state = prev;
            }
        } else if let Some(rest) = text.strip_prefix("ignored") {
            let diag_name = rest.trim().trim_matches('"').trim_start_matches("-W");
            if !diag_name.is_empty() {
                self.diag_state.ignored.insert(diag_name.to_string());
                self.diag_state.as_error.remove(diag_name);
            }
        } else if let Some(rest) = text.strip_prefix("warning") {
            let diag_name = rest.trim().trim_matches('"').trim_start_matches("-W");
            if !diag_name.is_empty() {
                self.diag_state.ignored.remove(diag_name);
                self.diag_state.as_error.remove(diag_name);
            }
        } else if let Some(rest) = text.strip_prefix("error") {
            let diag_name = rest.trim().trim_matches('"').trim_start_matches("-W");
            if !diag_name.is_empty() {
                self.diag_state.ignored.remove(diag_name);
                self.diag_state.as_error.insert(diag_name.to_string());
            }
        }
    }

    /// 处理 #pragma GCC poison ident1 ident2 ...
    /// 将指定标识符加入禁用集合, 后续预处理中遇到这些标识符时
    /// 发出编译错误 (系统头文件中豁免, 与 GCC 行为一致).
    fn handle_gcc_poison(&mut self, text: &str, _line_no: u32) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        // 支持空格分隔的多个标识符
        for ident in text.split_whitespace() {
            let ident = ident.trim();
            if !ident.is_empty() {
                self.poisoned_ids.insert(ident.to_string());
            }
        }
    }

    /// 处理 #pragma GCC visibility push/pop/set(...)
    ///
    /// 可见性值: default / hidden / protected / internal
    /// push: 保存当前可见性到栈
    /// pop:  从栈恢复可见性
    /// set(X): 直接设置可见性为 X
    fn handle_gcc_visibility(&mut self, text: &str, line_no: u32) {
        let text = text.trim();
        if text == "push" {
            // push: 保存当前可见性
            let current = self
                .visibility_stack
                .last()
                .cloned()
                .unwrap_or_else(|| "default".to_string());
            self.visibility_stack.push(current);
        } else if text == "pop" {
            // pop: 恢复可见性 (至少保留初始 "default")
            if self.visibility_stack.len() > 1 {
                self.visibility_stack.pop();
            }
            let current = self
                .visibility_stack
                .last()
                .cloned()
                .unwrap_or_else(|| "default".to_string());
            self.visibility_history.push((line_no, current));
        } else if let Some(rest) = text.strip_prefix("set") {
            // set(default) / set(hidden) / set(protected) / set(internal)
            let inner = rest
                .trim_start()
                .strip_prefix('(')
                .and_then(|s| s.strip_prefix(')'))
                .or_else(|| {
                    rest.trim_start()
                        .strip_prefix('(')
                        .and_then(|s| s.split(')').next())
                });
            if let Some(vis) = inner {
                let vis = vis.trim();
                match vis {
                    "default" | "hidden" | "protected" | "internal" => {
                        // 设置栈顶可见性
                        if let Some(top) = self.visibility_stack.last_mut() {
                            *top = vis.to_string();
                        }
                        self.visibility_history.push((line_no, vis.to_string()));
                    },
                    _ => {
                        // 未知可见性值, 静默忽略 (GCC 兼容)
                    },
                }
            }
        }
    }

    // 宏展开
    /// 顶层入口: 对一行文本做完全宏展开
    ///
    /// 第一轮展开可能留下跨边界调用: 函数式宏的替换结果末尾标识符
    /// 恰好与替换体后的 `(X)` 形成新函数式宏调用 (例如内核 cleanup.h
    /// DEFINE_LOCK_GUARD_1_COND 模式):
    ///   #define F(X...) CONCATENATE(F_, COUNT_ARGS(X))(X)
    /// 第一轮展开 CONCATENATE 得到 F_3(…) 但 `(…)` 未被识别为新宏调用;
    /// 第二轮重扫描即可捕获 F_3(…).
    ///
    /// 第二轮不能用空禁用集: 自引用宏 (如 glibc 的
    /// `#define sa_handler __sigaction_handler.sa_handler`) 在单轮内由
    /// disabled set "paint blue", 空禁用集重扫会把它重复展开成
    /// __sigaction_handler.__sigaction_handler.sa_handler. 因此第二轮
    /// 禁用集 = 第一轮实际展开过的全部宏名: 自引用 token 不再展开,
    /// 而跨边界调用的目标 (## 拼接产生的新宏名) 从未展开过, 不受影响.
    fn expand_macros(&mut self, line: &str, phys_lines: &[u32]) -> String {
        // 顶层块模式: phys_lines 与 line 中的行一一对应 (每行一个物理行号),
        // 使 __LINE__ 在展开块内按物理行精确定位
        self.expand_macros_map(line, LineMap::Block(phys_lines))
    }

    /// token 快路径的输入上限（`DCC_PP_TOKEN_MAX` 可覆盖）。
    ///
    /// token 流不是零成本的：`MacroTok` 每个都带 `String` + `HashSet`，而整份
    /// `.i` 常被当作**一个** active 块送进来（`emit_expanded_source` 只在指令
    /// 边界切块），5.3 MB 的块实测物化成 ~1.36 M 个 token / ~320 MB 峰值，且整块
    /// 只查一次展开缓存、拿不到复用收益；旧文本路径在同一输入上是 0.1 s / 27 MB。
    /// 64 KiB 之上交回旧路径，指令边界之间切出来的小块仍走快路径。
    const TOKEN_PATH_MAX_BLOCK: usize = 64 * 1024;

    /// 词法级宏展开（首选路径）。成功则返回 token 流展开后的源码文本；
    /// 遇到需要旧路径上下文的形状返回 `None`，由 `expand_macros_map` 回落。
    ///
    /// 与旧的「文本扫描 + 最多 8 轮重扫」不同：展开体插回输入流后从原位置
    /// 立即重扫，hideset 保证终止，因此不存在轮数上限；同一 (输入, 宏状态)
    /// 的展开结果进缓存，重复行直接命中。
    fn note_macro_change(&self) {
        self.macro_version
            .set(self.macro_version.get().wrapping_add(1));
    }

    /// 单项宏定义的两套贡献哈希: `(full, cache)`。
    /// `full` 覆盖 name/params/body/variadic（token 展开缓存必须对此敏感）；
    /// `cache` 对身份宏只留「定没定义 + 是否函数式」，与旧 `hash_macro_state` 语义一致。
    fn macro_hashes(name: &str, def: &MacroDef) -> (u64, u64) {
        const PRIME: u64 = 0x1000_0000_01b3;
        let mut full = Self::hash_content(name);
        full = full.wrapping_mul(PRIME) ^ 0xa5;
        if let Some(params) = &def.params {
            for p in params {
                full = full.wrapping_mul(PRIME) ^ Self::hash_content(p);
            }
        }
        full = full.wrapping_mul(PRIME) ^ Self::hash_content(&def.body);
        full = full.wrapping_mul(PRIME) ^ u64::from(def.variadic);

        let mut cache = Self::hash_content(name);
        cache = cache.wrapping_mul(PRIME) ^ 0x5a;
        if TU_IDENTITY_MACROS.contains(&name) {
            cache = cache.wrapping_mul(PRIME) ^ u64::from(def.params.is_some());
        } else {
            cache = cache.wrapping_mul(PRIME) ^ u64::from(def.variadic);
            if let Some(params) = &def.params {
                for p in params {
                    cache = cache.wrapping_mul(PRIME) ^ Self::hash_content(p);
                }
            }
            cache = cache.wrapping_mul(PRIME) ^ Self::hash_content(&def.body);
        }
        (full, cache)
    }

    /// 取当前宏表摘要；首次调用全表扫一遍建立，此后由 `set_macro`/`remove_macro` 增量维护。
    fn macro_state_digests(&self) -> MacroDigestPair {
        if let Some(d) = self.macro_digest.get() {
            return d;
        }
        let mut pair = MacroDigestPair::default();
        for (name, def) in &self.macros {
            let (full, cache) = Self::macro_hashes(name, def);
            pair.full.add(full);
            pair.cache.add(cache);
        }
        self.macro_digest.set(Some(pair));
        pair
    }

    /// 宏表写入的唯一入口之一：同时维护增量摘要与 include 变更日志。
    fn set_macro(&mut self, name: String, def: MacroDef) {
        if let Some(mut pair) = self.macro_digest.get() {
            if let Some(old) = self.macros.get(&name) {
                let (full, cache) = Self::macro_hashes(&name, old);
                pair.full.sub(full);
                pair.cache.sub(cache);
            }
            let (full, cache) = Self::macro_hashes(&name, &def);
            pair.full.add(full);
            pair.cache.add(cache);
            self.macro_digest.set(Some(pair));
        }
        self.log_macro_mutation(&name, self.macros.get(&name));
        self.macros.insert(name, def);
    }

    /// 宏表删除的唯一入口之一（返回被删定义，供 `#pragma pop_macro` 等复用）。
    fn remove_macro(&mut self, name: &str) -> Option<MacroDef> {
        let prev = self.macros.remove(name);
        if let Some(old) = &prev {
            if let Some(mut pair) = self.macro_digest.get() {
                let (full, cache) = Self::macro_hashes(name, old);
                pair.full.sub(full);
                pair.cache.sub(cache);
                self.macro_digest.set(Some(pair));
            }
            self.log_macro_mutation(name, Some(old));
        }
        prev
    }

    /// 头文件缓存：开始记录本次条目处理期间的宏变更（只记名字 + 首次改前值）。
    /// 按嵌套深度压栈：外层条目也必须在自己的日志里看到内层 include 的改动，
    /// 因为外层缓存条目回放的是整段输出（内层不会单独回放）。
    fn begin_macro_log(&self) {
        self.macro_change_log
            .borrow_mut()
            .push(FastStrMap::default());
    }

    /// 结束当前层记录并交还变更日志。
    fn end_macro_log(&self) -> FastStrMap<Option<MacroDef>> {
        self.macro_change_log.borrow_mut().pop().unwrap_or_default()
    }

    fn log_macro_mutation(&self, name: &str, prev: Option<&MacroDef>) {
        if let Ok(mut logs) = self.macro_change_log.try_borrow_mut() {
            for log in logs.iter_mut() {
                if !log.contains_key(name) {
                    log.insert(name.to_string(), prev.cloned());
                }
            }
        }
    }

    fn current_macro_hash(&self) -> u64 {
        self.macro_state_digests()
            .full
            .finish(0xcbf2_9ce4_8422_2325)
    }

    fn is_poisoned(&self, t: &crate::macro_tokens::MacroTok) -> bool {
        t.kind == crate::macro_tokens::TkKind::Ident && self.poisoned_ids.contains(&t.text)
    }

    /// 把当前宏表 lex 成 token 视图；任一定义需要旧路径上下文时返回 `None`
    /// （整张视图作废，交给文本路径）。
    fn build_token_macros(
        &self,
    ) -> Option<std::collections::HashMap<String, crate::macro_tokens::TokenMacro>> {
        use crate::macro_tokens::{self, MacroTok, TokenMacro};
        let mut defs = std::collections::HashMap::with_capacity(self.macros.len());
        for (name, def) in &self.macros {
            let body = macro_tokens::lex(&def.body).ok()?;
            if body.iter().any(|t: &MacroTok| {
                macro_tokens::needs_legacy_context(t)
                    || self.is_poisoned(t)
                    || (t.kind == crate::macro_tokens::TkKind::Ident
                        && TU_IDENTITY_MACROS.contains(&t.text.as_str()))
            }) {
                return None;
            }
            defs.insert(
                name.clone(),
                TokenMacro {
                    params: def.params.clone(),
                    variadic: def.variadic,
                    body,
                },
            );
        }
        Some(defs)
    }

    fn try_lexical_expand(&self, line: &str) -> Option<String> {
        if std::env::var("DCC_PP_TOKEN_RESCAN")
            .map(|v| v == "0")
            .unwrap_or(false)
        {
            return None;
        }
        // 大块交给旧文本路径（理由与阈值见 [`TOKEN_PATH_MAX_BLOCK`]）。
        let max_input = std::env::var("DCC_PP_TOKEN_MAX")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(Self::TOKEN_PATH_MAX_BLOCK);
        if line.len() > max_input {
            return None;
        }
        use crate::macro_tokens;
        // 宏表视图按版本缓存：旧实现每个展开块都排序 + 重新 lex 整张宏表，
        // 内核尺度是「块数 × 宏数」次 body lex。先取视图；视图不可用时
        // 连输入 token 都不必 lex。
        let version = self.macro_version.get();
        let poison_len = self.poisoned_ids.len();
        let mut table = self.token_macro_cache.borrow_mut();
        let stale = table
            .as_ref()
            .map(|t| t.version != version || t.poison_len != poison_len)
            .unwrap_or(true);
        if stale {
            let defs = self.build_token_macros();
            *table = Some(TokenMacroTable {
                version,
                poison_len,
                defs,
            });
        }
        let defs = table.as_ref().and_then(|t| t.defs.as_ref())?;
        let input = macro_tokens::lex(line).ok()?;
        // 旧路径私有的控制字符哨兵、上下文宏都必须留给旧路径。
        if input.iter().any(|t| {
            macro_tokens::needs_legacy_context(t)
                || self.is_poisoned(t)
                || (t.kind == crate::macro_tokens::TkKind::Ident
                    && TU_IDENTITY_MACROS.contains(&t.text.as_str()))
        }) {
            // 身份宏的读取要记进 include 缓存的 IDREAD 段，token 层不碰那套协议。
            return None;
        }
        let macro_hash = self.current_macro_hash();
        let cache = self.expansion_cache.borrow();
        let key = cache.key(&input, macro_hash);
        if let Some(hit) = cache.get(key) {
            return Some(macro_tokens::render(hit));
        }
        drop(cache);
        // 展开次数超过深度上限时回落旧路径：那条路径会发 W0201 并保持
        // `macro_depth_limit` 的既有诊断语义。
        let expanded = macro_tokens::expand(input.clone(), defs, self.macro_depth_limit).ok()?;
        let text = macro_tokens::render(&expanded);
        self.expansion_cache.borrow_mut().insert(key, expanded);
        Some(text)
    }

    /// expand_macros 的通用实现; 行号映射由调用方给定 (顶层 Block /
    /// 递归 Scalar, 见 LineMap)。
    fn expand_macros_map(&mut self, line: &str, map: LineMap) -> String {
        // 首选 token 流展开：跨边界调用在流内就地重扫，没有 8 轮上限；
        // 命中缓存的重复行直接返回。需要旧路径上下文时回落。
        if let Some(out) = self.try_lexical_expand(line) {
            return out;
        }
        // 不能用 macros.is_empty() 早退: __COUNTER__ / __FILE__ / __LINE__
        // 等特殊 token 不在 macros 表内, 必须进入 expand_with_disabled
        //
        // 嵌套调用 (tail_call 递归) 时先保存外层记录, 结束时合并回去
        let saved = std::mem::take(&mut *self.expanded_macros.borrow_mut());
        if std::env::var("DCC_PP_DEBUG").is_ok() && line.contains("asm_inline") {
            eprintln!(
                "[pp-debug] MAP_ENTER saved={} depth={} line_hdr={:?}",
                saved.len(),
                EXPAND_DEPTH.with(|c| c.get()),
                &line[..line.len().min(60)]
            );
        }
        self.expanded_macros.borrow_mut().clear();
        let disabled = HashSet::new();
        // 只有最外层展开才还原 paint-blue 占位符（见 map_expand_nesting 注释）。
        let nesting = {
            let mut d = self.map_expand_nesting.borrow_mut();
            *d += 1;
            *d
        };
        let mut result = self.expand_with_disabled(line, &disabled, map);
        let mut expanded = std::mem::take(&mut *self.expanded_macros.borrow_mut());
        // 迭代重扫描到不动点: 一轮展开可能留下跨边界宏调用 —— 函数式宏的
        // 替换体以宏名结尾、实参表在替换体之外 (cleanup.h 的
        // DEFINE_LOCK_GUARD_1_COND: CONCATENATE(F_, COUNT_ARGS(X))(X)),
        // 要重扫才能把「宏名 + 后面的 (…)」接成新调用; 而重扫展开出的
        // 新替换体又可能再留下跨边界调用, 两轮不够。nouveau 的 PUSH_MTHD
        // 链 PUSH→PUSH_→PUSH_NV_4→PUSH_4D 实测残留 `PUSH_4D(,MTHD, …)`
        // (E0006 expected expression, got Comma)。
        // 迭代到文本不再变化为止 (上限 8 轮防病态输入); 一轮没展开任何
        // 宏时后续轮不可能再变化, 提前收手避免无谓的全行重扫。
        if result != line {
            for _ in 0..8 {
                // 每轮禁用集重算, 只保留"展开结果仍含自身标识符"的自引用宏
                // (如 glibc `#define sa_handler __sigaction_handler.sa_handler`)。
                // 纯转发宏 (如内核 `#define asm_inline asm __inline`、
                // `#define __always_inline inline __attribute__((__always_inline__))`)
                // 展开结果不含自身 token, 重新展开是安全的; 若把它们整体禁掉,
                // 链式宏调用在重扫描 (如 GEN_BINARY_RMWcc_5(..) 展开出的
                // __GEN_RMWcc body 里的 asm_inline) 会被 paint blue 误伤而残留,
                // 导致预处理输出含未展开宏名而编译失败。
                let mut self_ref = HashSet::new();
                for name in &expanded {
                    if let Some(def) = self.macros.get(name) {
                        if Self::body_contains_ident(&def.body, name) {
                            self_ref.insert(name.clone());
                        }
                    }
                }
                self.expanded_macros.borrow_mut().clear();
                let next = self.expand_with_disabled(&result, &self_ref, map);
                let newly = std::mem::take(&mut *self.expanded_macros.borrow_mut());
                let changed = next != result;
                let expanded_something = !newly.is_empty();
                result = next;
                expanded.extend(newly);
                if !changed || !expanded_something {
                    break;
                }
            }
        }
        if nesting == 1 && !self.painted_tokens.is_empty() {
            result = Self::restore_painted_tokens(result, &mut self.painted_tokens);
        }
        *self.map_expand_nesting.borrow_mut() -= 1;
        // 丢弃重扫描循环外的残留记录, 把所有轮次展开过的宏合并回外层记录
        self.expanded_macros.borrow_mut().clear();
        let saved_len = saved.len();
        let mut merged = saved;
        merged.extend(expanded);
        let merged_len = merged.len();
        *self.expanded_macros.borrow_mut() = merged;
        if std::env::var("DCC_PP_DEBUG").is_ok() && result.contains("asm_inline") {
            eprintln!(
                "[pp-debug] MAP_EXIT saved={} merged={} result_has_asm_inline={}",
                saved_len,
                merged_len,
                result.contains("asm_inline")
            );
        }
        result
    }

    /// 单次扫描把 `\x03<idx>\x03` 占位符换回原拼写。
    ///
    /// 旧实现对每个 painted 名字都做一次 `contains` + `replace`，是
    /// O(painted × text)；占位符编号就是表下标，一次线性扫描即可全部替换。
    fn replace_painted_placeholders(text: &str, painted: &[String]) -> Option<String> {
        if painted.is_empty() {
            return None;
        }
        let bytes = text.as_bytes();
        if !bytes.contains(&3) {
            return None;
        }
        let mut out = String::with_capacity(text.len());
        let mut last = 0usize;
        let mut i = 0usize;
        let mut changed = false;
        while i < bytes.len() {
            if bytes[i] == 3 {
                let mut j = i + 1;
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                if j > i + 1 && j < bytes.len() && bytes[j] == 3 {
                    if let Ok(idx) = text[i + 1..j].parse::<usize>() {
                        if let Some(name) = painted.get(idx) {
                            out.push_str(&text[last..i]);
                            out.push_str(name);
                            last = j + 1;
                            i = j + 1;
                            changed = true;
                            continue;
                        }
                    }
                }
            }
            i += 1;
        }
        if !changed {
            return None;
        }
        out.push_str(&text[last..]);
        Some(out)
    }

    /// 把 paint-blue 占位符 `\x03<idx>\x03` 换回原标识符（最外层展开结束时调用）。
    /// 占位符以控制字符包裹、内容只有数字，任何一轮重扫都不会把它读成标识符；
    /// 还原后文本不再被扫描，因此不会重新触发宏展开。
    fn restore_painted_tokens(text: String, painted: &mut Vec<String>) -> String {
        let out = Self::replace_painted_placeholders(&text, painted).unwrap_or(text);
        painted.clear();
        out
    }

    /// body 中是否出现 name 作为完整标识符 (前后都不是标识符字符)。
    /// 用于判断宏展开结果是否仍含自身 token (真自引用)。
    /// 注意不能用子串匹配: `#define __always_inline inline \
    /// __attribute__((__always_inline__))` 的 body 含 `__always_inline__`
    /// 子串 `__always_inline`, 但那是另一个标识符, 并非自引用。
    /// 边界 (body 开头/末尾) 视为安全分隔符: name 位于开头/末尾时
    /// 前后无字符, 是完整标识符。
    fn body_contains_ident(body: &str, name: &str) -> bool {
        let bytes = body.as_bytes();
        let mut start = 0;
        while let Some(rel) = body[start..].find(name) {
            let pos = start + rel;
            let end = pos + name.len();
            // 开头/末尾是安全边界, 中间位置按实际字符判断
            let before_ok = pos == 0 || {
                let b = bytes[pos - 1];
                !b.is_ascii_alphanumeric() && b != b'_'
            };
            let after_ok = end >= bytes.len() || {
                let a = bytes[end];
                !a.is_ascii_alphanumeric() && a != b'_'
            };
            if before_ok && after_ok {
                return true;
            }
            start = end;
        }
        false
    }

    /// 用禁用集展开文本; `map` 提供 __LINE__ 的行号映射
    fn expand_with_disabled(
        &mut self,
        text: &str,
        disabled: &HashSet<String>,
        map: LineMap,
    ) -> String {
        // 递归深度保护：宏互相引用时避免栈溢出
        // 深度上限由 -fmacro-backtrace-limit=N 配置 (默认 128)
        let limit = self.macro_depth_limit;
        let depth = EXPAND_DEPTH.with(|d| {
            let v = d.get();
            d.set(v + 1);
            v
        });
        if depth as usize > limit {
            EXPAND_DEPTH.with(|d| d.set(depth));
            // 每 TU 仅发一条 W0201 警告, 避免递归链中重复刷屏
            if !*self.depth_limit_warned.borrow() {
                *self.depth_limit_warned.borrow_mut() = true;
                let line = map.line(0);
                let hdr = &text[..text.len().min(60)];
                self.push_warning(self.warn_at(
                    "W0201",
                    format!(
                        "macro expansion depth limit ({}) reached; \
                         expansion of '{}' left unexpanded",
                        limit, hdr
                    ),
                    line,
                ));
            }
            if std::env::var("DCC_PP_DEBUG").is_ok() {
                eprintln!(
                    "[pp-debug] DEPTH_LIMIT depth={} text={:?}",
                    depth,
                    &text[..text.len().min(200)]
                );
            }
            return text.to_string();
        }
        let result = self.expand_with_disabled_inner(text, disabled, map);
        EXPAND_DEPTH.with(|d| d.set(depth));
        result
    }

    /// 宏替换列表与剩余输入之间的**边界重扫**（C11 6.10.3.4）。
    ///
    /// 函数式宏的替换列表末尾可能是另一个函数式宏名，而它的实参表还在
    /// **输入流**里。nouveau 的
    ///   `#define DRF_TD(A...) DRF_TD_(X, ##A, DRF_TD_I, DRF_TD_N)(X, ##A)`
    /// 展开出 `DRF_TD_N` 后，输入流剩下 `(X, ##A)`（`##A` 已换成原始
    /// token）。标准要求把两者接成一次**新的宏调用**再扫——实参在收集
    /// 阶段不预展开。旧实现把剩余输入逐个 token 接着展开，于是
    /// `NV_DISP_CORE_NOTIFIER_1` 先被替换成 `0x00000000`，再与
    /// `_COMPLETION_0` 粘成 `0x00000000_COMPLETION_0`（E0006），
    /// 连带 dispnv50（core507d/base507c/ovly827e）与 tegra 全组失败。
    ///
    /// 触发条件：out 末尾（跳过尾部空白）是函数式宏名，且输入流从 *i 起
    /// 跳过空白后是 `(`；该宏不在禁用集里才吸收。返回吸收的参数表里
    /// 包含的换行数，让调用方维护 `__LINE__` 的行号计数。
    fn absorb_trailing_macro_call(
        &mut self,
        out: &mut String,
        bytes: &[u8],
        i: &mut usize,
        disabled: &HashSet<String>,
        nl: u32,
    ) -> u32 {
        let mut end = out.len();
        while end > 0 && out.as_bytes()[end - 1].is_ascii_whitespace() {
            end -= 1;
        }
        let mut start = end;
        while start > 0 {
            let c = out.as_bytes()[start - 1];
            if c.is_ascii_alphanumeric() || c == b'_' {
                start -= 1;
            } else {
                break;
            }
        }
        if start == end {
            return 0;
        }
        let name = &out[start..end];
        let is_fn_macro = self
            .macros
            .get(name)
            .map(|d| d.params.is_some())
            .unwrap_or(false);
        if !is_fn_macro || disabled.contains(name) {
            return 0;
        }
        let len = bytes.len();
        let mut j = *i;
        while j < len && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if j >= len || bytes[j] != b'(' {
            return 0;
        }
        let name = name.to_string();
        let paren = j;
        j += 1;
        // 只为把 j 推进到匹配的 ')' 之后；参数原文直接取自 bytes[paren..j]，
        // 保留空白/注释去掉后的原始 token 形状（字符化与 ## 需要原拼写）。
        let _ = self.parse_macro_args(bytes, &mut j);
        let mut call_text = String::with_capacity(name.len() + (j - paren));
        call_text.push_str(&name);
        call_text.push_str(unsafe { std::str::from_utf8_unchecked(&bytes[paren..j]) });
        // 用外层 disabled 展开：自引用（替换体末尾又是本宏）交给
        // expand_with_disabled 内部的 new_disabled 涂蓝，只展开一次。
        let expanded = self.expand_with_disabled(&call_text, disabled, LineMap::Scalar(nl));
        out.truncate(start);
        out.push_str(&expanded);
        let consumed_nl = bytes[*i..j].iter().filter(|&&b| b == b'\n').count() as u32;
        *i = j;
        consumed_nl
    }
}
impl Preprocessor {
    #[allow(clippy::too_many_arguments)]
    fn save_to_cache(
        &self,
        cache_path: &Path,
        output: &str,
        macros: &FastStrMap<MacroDef>,
        removed: &[String],
        deps: &[(String, u64)],
        counter_delta: u32,
        line_spans: &[(u32, String, u32, u32)],
        identity: &[(String, u64)],
        pack: &PackCacheData,
    ) {
        let mut content = String::from("DCC_CACHE_V9\n");
        content.push_str(&format!("COUNTER_DELTA\t{}\n", counter_delta));
        // 本条输出真读到过的身份宏（名字 + 当时定义指纹），命中时逐项校。
        content.push_str("IDREAD\n");
        for (name, hash) in identity {
            content.push_str(&format!("{}\t{:x}\n", name, hash));
        }
        content.push_str("END_IDREAD\n");
        content.push_str("DEPS\n");
        for (p, h) in deps {
            content.push_str(&format!("{}\t{:x}\n", p, h));
        }
        content.push_str("END_DEPS\n");
        content.push_str("REMOVED\n");
        for name in removed {
            content.push_str(&format!("{}\n", name));
        }
        content.push_str("END_REMOVED\n");
        content.push_str(output);
        content.push_str("END_OUTPUT\n");
        content.push_str("LINESPANS\n");
        for (rel, file, src_start, count) in line_spans {
            content.push_str(&format!("{}\t{}\t{}\t{}\n", rel, file, src_start, count));
        }
        content.push_str("END_LINESPANS\n");
        // PACK 段: 命中时据此重建 pack_history 并恢复 pack 栈深度。
        content.push_str("PACK\n");
        content.push_str(&format!("ENTRY\t{}\n", Self::format_pack_stack(&pack.entry_stack)));
        content.push_str("EVENTS\n");
        for (rel, val) in &pack.events {
            match val {
                Some(n) => content.push_str(&format!("{}\t{}\n", rel, n)),
                None => content.push_str(&format!("{}\t-\n", rel)),
            }
        }
        content.push_str("END_EVENTS\n");
        for val in &pack.exit_stack {
            match val {
                Some(n) => content.push_str(&format!("{}\n", n)),
                None => content.push_str("-\n"),
            }
        }
        content.push_str("END_PACK\n");

        for (name, def) in macros {
            // 格式: NAME\tPARAMS\tVARIADIC\tBODY
            let params_str = match &def.params {
                None => "-".to_string(),
                Some(p) => p.join(","),
            };
            let variadic_str = if def.variadic { "1" } else { "0" };
            content
                .push_str(&format!("{}\t{}\t{}\t{}\n", name, params_str, variadic_str, def.body));
        }

        // 原子写入: 先写**本进程独占**的临时文件再重命名,防止并行编译时缓存文件损坏。
        //
        // tmp 名必须按 pid 唯一化：`-j8` 下多个 dcc 会同时收尾**同一个**头文件的缓存条目
        // （cache key 只看 include 路径），共用一个 `xxx.tmp` 时两边 `fs::write` 会在同一个
        // inode 上交错写 —— rename 之后留下的是两份内容混在一起的条目。后果不是「难看」而是
        // **语义错**：段标记（`END_DEPS`/`END_OUTPUT`）可能成对出现在错位的位置上，
        // `load_from_cache` 解析「成功」却拿到半份宏表，于是某个头文件里的 enum 整个消失。
        // 内核里表现为 `error[E1006]: global initializer … not a supported constant expression`
        // （实测 `drivers/net/wireless/ti/wl12xx/main.c` 的 `wl12xx_conf`，单跑必过、`-j8` 下偶发）
        // 以及 `Bus error (core dumped)`。
        let tmp_path = cache_path.with_extension(format!("tmp.{}", std::process::id()));
        if fs::write(&tmp_path, &content).is_ok() {
            let _ = fs::rename(&tmp_path, cache_path);
        }
    }
}

// include 缓存根的单测注入点。下面两条缓存回归用例要把缓存写到临时目录, 但**不能**
// 用 `std::env::set_var("HOME", ..)` 去做这个隔离:
//   1. libtest 在同一进程里多线程跑用例, `set_var` 与并发 `var` 在 glibc 层就是数据
//      竞争 —— `setenv` 重写 environ 那一格时, 另一线程刚 `getenv` 拿到的指针可能正被
//      覆盖。症状是"偶发一条用例红, 重跑又绿", 且线程数一改一改。
//   2. `HOME` 设了不还: 用例结尾 `remove_dir_all` 之后, 进程里剩下所有用例的缓存根都
//      指向一个不存在的目录, 缓存静默失效 —— 用例之间因此互相可见, 结果取决于交错顺序。
// 与 `tests/harness/mod.rs` 里"旋钮一律随子进程下发"是同一条纪律: 进程环境一个字都
// 不改。`preprocess` 不起线程, 所以只对本线程可见的 thread-local 注入足够。
#[cfg(test)]
thread_local! {
    static CACHE_ROOT_OVERRIDE: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}
