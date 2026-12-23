// src/preproc.rs - C 预处理器
// 预处理 = 文本变换 + 宏展开。在词法分析之前运行。
// 行级处理 #include/#define/#if, 然后 token 级宏展开。

use crate::cli::{Arch, Os, StdMode, TargetTriple};
// 进程内热表（宏表、include 记录、守卫表）改走 FNV-1a：理由与边界见 `fast_hash` 模块头。
use crate::diagnostics::{Diagnostic, Span};
use crate::fast_hash::{FastStrMap, FastStrSet};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// 逻辑行: 反斜杠续接行合并后的文本 + 其覆盖的物理行号范围 (1-based)。
/// SourceLoc 追踪的核心: 诊断 / __LINE__ / 输出行号一律以此映射到物理行。
#[derive(Debug, Clone)]
struct LogicalLine {
    text: String,
    phys_start: u32,
    phys_end: u32,
}

/// C++ raw 字符串的预处理护栏。
///
/// 预处理按逻辑行工作, 但 raw 字符串**正文**不是代码: 里面的 `//`、`#`、
/// 行尾 `\` 都是内容 ([lex.raw]/1)。阶段 2 的续行拼接、阶段 3 的注释删除、
/// 指令识别与宏展开都必须跨过整段 raw 字面量。这个状态机只负责认出跨度,
/// 其余字符照旧交给原有逻辑; `in_comment` 与主循环的跨行块注释状态同源,
/// 保证注释里的 `R"` 不会被误认成 raw 起点。
#[derive(Default)]
struct RawTrack {
    delim: Option<String>,
    in_comment: bool,
    /// C 模式没有 raw 字符串 (`R"(x)"` 是标识符 R + 普通字符串)。
    cpp: bool,
}

impl RawTrack {
    fn new(cpp: bool) -> Self {
        Self {
            delim: None,
            in_comment: false,
            cpp,
        }
    }

    /// 在 `i` 处识别 raw 字符串开头 (含 `u8R"` / `uR"` / `UR"` / `LR"` 前缀)。
    /// 返回 (d-char-seq, `(` 之后的位置)。前缀/`R` 前面不能是标识符续接字符,
    /// 否则 `fooR"(x)"` 里的 `R` 只是标识符的一部分。
    fn raw_open(text: &str, i: usize, cpp: bool) -> Option<(String, usize)> {
        if !cpp {
            return None;
        }
        let b = text.as_bytes();
        let is_ident = |p: usize| p < b.len() && (b[p].is_ascii_alphanumeric() || b[p] == b'_');
        let rpos = if b.get(i) == Some(&b'R') && b.get(i + 1) == Some(&b'"') {
            if i > 0 && is_ident(i - 1) {
                return None;
            }
            i
        } else if i > 0
            && matches!(b[i - 1], b'u' | b'U' | b'L')
            && b.get(i) == Some(&b'R')
            && b.get(i + 1) == Some(&b'"')
        {
            if i >= 2 && is_ident(i - 2) {
                return None;
            }
            i
        } else if i > 1
            && b[i - 2] == b'u'
            && b[i - 1] == b'8'
            && b.get(i) == Some(&b'R')
            && b.get(i + 1) == Some(&b'"')
        {
            if i >= 3 && is_ident(i - 3) {
                return None;
            }
            i
        } else {
            return None;
        };
        // [lex.raw]/2: d-char-seq 至多 16 字节, 且不含空白/`(`/`)`/`\`/`"`。
        let mut j = rpos + 2;
        let ds = j;
        while j < b.len() && b[j] != b'(' {
            let c = b[j];
            if c == b'"'
                || c.is_ascii_whitespace()
                || c == b')'
                || c == b'\\'
                || c > 127
                || j - ds >= 16
            {
                return None;
            }
            j += 1;
        }
        if j >= b.len() {
            return None;
        }
        Some((text[ds..j].to_string(), j + 1))
    }

    /// 一行内 raw 字面量的收尾形态: `)` + d-char-seq + `"`。
    fn raw_close(delim: &str) -> String {
        format!("){}\"", delim)
    }

    /// 逐行扫描; `out` 为 Some 时同时产出阶段 3 文本 (去注释, raw 正文原样)。
    /// 返回 (行首是否在 raw 内, 行尾是否在 raw 内)。
    fn walk_line(&mut self, text: &str, mut out: Option<&mut String>) -> (bool, bool) {
        let starts_in_raw = self.delim.is_some();
        let b = text.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if let Some(d) = self.delim.clone() {
                let close = Self::raw_close(&d);
                match text[i..].find(&close) {
                    Some(k) => {
                        let end = i + k + close.len();
                        if let Some(o) = out.as_deref_mut() {
                            o.push_str(&text[i..end]);
                        }
                        i = end;
                        self.delim = None;
                    },
                    None => {
                        if let Some(o) = out.as_deref_mut() {
                            o.push_str(&text[i..]);
                        }
                        return (starts_in_raw, true);
                    },
                }
                continue;
            }
            if self.in_comment {
                if b[i] == b'*' && i + 1 < b.len() && b[i + 1] == b'/' {
                    i += 2;
                    self.in_comment = false;
                } else {
                    i += 1;
                }
                continue;
            }
            let c = b[i];
            if c == b'/' && i + 1 < b.len() && b[i + 1] == b'/' {
                if let Some(o) = out.as_deref_mut() {
                    o.push(' ');
                }
                break;
            }
            if c == b'/' && i + 1 < b.len() && b[i + 1] == b'*' {
                if let Some(o) = out.as_deref_mut() {
                    o.push(' ');
                }
                i += 2;
                self.in_comment = true;
                continue;
            }
            if c == b'"' || c == b'\'' {
                let j = Self::skip_quoted(text, i, c);
                if let Some(o) = out.as_deref_mut() {
                    o.push_str(&text[i..j]);
                }
                i = j;
                continue;
            }
            if let Some((dl, after)) = Self::raw_open(text, i, self.cpp) {
                self.delim = Some(dl);
                if let Some(o) = out.as_deref_mut() {
                    o.push_str(&text[i..after]);
                }
                i = after;
                continue;
            }
            let step = utf8_char_len(b[i]);
            if let Some(o) = out.as_deref_mut() {
                o.push_str(&text[i..i + step]);
            }
            i += step;
        }
        (starts_in_raw, self.delim.is_some())
    }

    /// 跳过普通 (非 raw) 字面量; 反斜杠转义连同下一个字节一起跳过。
    fn skip_quoted(text: &str, start: usize, quote: u8) -> usize {
        let b = text.as_bytes();
        let mut j = start + 1;
        while j < b.len() && b[j] != quote {
            if b[j] == b'\\' && j + 1 < b.len() {
                j += 1;
            }
            j += 1;
        }
        if j < b.len() {
            j += 1;
        }
        j
    }
}

/// UTF-8 首字节 → 字符字节数; 非特殊字节逐字符拷贝时用来落在字符边界上。
fn utf8_char_len(b: u8) -> usize {
    match b {
        0..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF7 => 4,
        _ => 1,
    }
}

/// __LINE__ 行号映射: 把展开文本内的换行计数映射回物理行号。
/// Block: 顶层块模式 — 行 i (0-based) 对应 phys_lines[i] (flush 时
/// 传入的物理行号表, 续接行按逻辑行首行计);
/// Scalar: 递归模式 — 基础物理行号 + 换行偏移 (宏体/参数展开等
/// 单行递归层级, GCC 语义下 __LINE__ 取调用点所在行)。
#[derive(Clone, Copy)]
enum LineMap<'a> {
    Block(&'a [u32]),
    Scalar(u32),
}

impl<'a> LineMap<'a> {
    fn line(&self, nl: u32) -> u32 {
        match *self {
            LineMap::Block(lines) => {
                let idx = nl as usize;
                if idx < lines.len() {
                    lines[idx]
                } else if lines.is_empty() {
                    1
                } else {
                    *lines.last().unwrap()
                }
            },
            LineMap::Scalar(base) => base + nl,
        }
    }
}

/// 宏表状态的**加性摘要**。
///
/// `hash_macro_state` 旧实现每次 include 都 `keys().collect()` + `sort()` + 逐项哈希，
/// 一次内核 TU 有 ~1300 个 include、表里 ~1500 个宏 ⇒ O(include × 宏) 次排序/哈希。
/// 这里把「一项宏定义的贡献」做成可加可减的摘要：`#define/#undef` 只更新被改的那一项，
/// 取摘要时 O(1)。`sum`/`sum2` 是可交换的（加法），因此不需要排序；
/// `sum2` 用另一奇常数派生，两个和一起用把「集合同余」的碰撞概率压到可忽略。
#[derive(Clone, Copy, Default)]
struct MacroDigest {
    sum: u64,
    sum2: u64,
    count: u64,
}

impl MacroDigest {
    #[inline]
    fn add(&mut self, h: u64) {
        self.sum = self.sum.wrapping_add(h);
        self.sum2 = self
            .sum2
            .wrapping_add(h.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        self.count = self.count.wrapping_add(1);
    }

    #[inline]
    fn sub(&mut self, h: u64) {
        self.sum = self.sum.wrapping_sub(h);
        self.sum2 = self
            .sum2
            .wrapping_sub(h.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        self.count = self.count.wrapping_sub(1);
    }

    #[inline]
    fn finish(&self, seed: u64) -> u64 {
        let mut h = seed ^ self.count.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        h = (h.rotate_left(23) ^ self.sum).wrapping_mul(0x1000_0000_01b3);
        h = (h.rotate_left(17) ^ self.sum2).wrapping_mul(0x1000_0000_01b3);
        h
    }
}

/// 两套摘要：`full` 供 token 展开缓存（任何定义变化都须失效），
/// `cache` 供 include 缓存键（身份宏只烘「定没定义」，见 `TU_IDENTITY_MACROS`）。
#[derive(Clone, Copy, Default)]
struct MacroDigestPair {
    full: MacroDigest,
    cache: MacroDigest,
}

/// token 级宏视图缓存：按 `(macro_version, poisoned 集合大小)` 惰性重建，
/// 避免 `try_lexical_expand` 每个展开块都排序 + 重新 lex 整张宏表。
struct TokenMacroTable {
    version: u64,
    poison_len: usize,
    /// `None` = 该宏表无法 token 化（含 `__VA_ARGS__`/`_Pragma` 等），回落文本路径。
    defs: Option<std::collections::HashMap<String, crate::macro_tokens::TokenMacro>>,
}

pub struct Preprocessor {
    macros: FastStrMap<MacroDef>,
    /// token 级宏展开缓存（键含宏状态哈希，宏表变化自然失效）。
    expansion_cache: RefCell<crate::macro_tokens::ExpansionCache>,
    /// 宏表版本号：宏表被 `#define/#undef` 改动时自增，供展开缓存与 token 视图失效。
    macro_version: Cell<u64>,
    /// 宏表状态的增量摘要（`None` = 尚未建立；首次使用时全表扫一遍后转为增量维护）。
    macro_digest: Cell<Option<MacroDigestPair>>,
    /// token 宏视图缓存（按 `macro_version` 重建，见 `TokenMacroTable`）。
    token_macro_cache: RefCell<Option<TokenMacroTable>>,
    /// 头文件缓存条目的宏变更日志栈（每层 include 一帧）：记录本条目处理期间
    /// 被改过的宏名及其**首次**改前值。用它替代「进入 include 时 clone 整张宏表 +
    /// 结束时全表求差集」的 O(表大小) 做法。
    macro_change_log: RefCell<Vec<FastStrMap<Option<MacroDef>>>>,
    include_paths: Vec<PathBuf>,
    /// 系统搜索路径 (-isystem, 在用户路径之后、标准路径之前)
    system_paths: Vec<PathBuf>,
    /// -iquote 搜索路径: 仅用于 "..." 引号包含的搜索路径
    quote_paths: Vec<PathBuf>,
    /// -idirafter 搜索路径: 在所有其他路径之后搜索的目录
    after_paths: Vec<PathBuf>,
    /// #pragma once 文件
    pragma_once: FastStrSet,
    diags: Vec<Diagnostic>,
    /// 条件编译栈: true = 当前分支激活, false = 跳过
    cond_stack: Vec<CondState>,
    /// 输出缓冲
    out: String,
    /// 输出行数计数器 (用于 LineMap 区间记录)
    out_lines: u32,
    /// 当前文件名 (用于诊断 + __FILE__)
    file: String,
    /// 搜索路径基准目录
    base_dir: PathBuf,
    /// 当前行号 (用于 __LINE__)
    cur_line: u32,
    /// 行号映射区间: 预处理输出行号 → 源文件 (file, src_line)
    line_map: Vec<LineSpan>,
    /// 编译日期/时间 (用于 __DATE__ / __TIME__)
    compile_date: String,
    compile_time: String,
    /// __COUNTER__ 计数器: 每个 TU 从 0 开始, 每次访问后自增。
    /// 跨宏展开阶段共享, 缓存中以"宏表 + counter"哈希锁定
    counter: u32,
    /// 诊断状态栈 (用于 #pragma GCC diagnostic push/pop)
    diag_stack: Vec<DiagState>,
    /// 当前诊断设置
    diag_state: DiagState,
    /// 全局类型注册表: 头文件缓存目录
    cache_dir: Option<PathBuf>,
    /// 跨行注释状态: true = 当前在多行注释 /* ... 中
    in_comment: bool,
    /// 成功打开过的 include 路径 (供 -MD/-MMD)
    deps: Vec<String>,
    /// #pragma pack 栈: 栈顶是当前 packing 对齐 (None = 默认 8)
    pack_stack: Vec<Option<usize>>,
    /// #pragma pack 变更历史: (行号, 新对齐). 供 parser 按位置查询
    pack_history: Vec<(u32, Option<usize>)>,
    /// #pragma push_macro/pop_macro 栈: 宏名 -> 历史定义栈 (None 表示未定义)
    macro_stack: HashMap<String, Vec<Option<MacroDef>>>,
    /// #pragma weak 记录的弱符号集合 (在 codegen 中处理)
    pub weak_symbols: HashSet<String>,
    /// #pragma STDC FENV_ACCESS 状态
    pub fenv_access: bool,
    /// #pragma STDC FP_CONTRACT 状态: ON 为 true, OFF/DEFAULT 为 false.
    pub fp_contract: bool,
    /// #pragma STDC CX_LIMITED_RANGE 状态: ON 为 true, OFF/DEFAULT 为 false.
    pub cx_limited_range: bool,
    /// -fmacro-prefix-map: __FILE__ 路径重映射表
    macro_prefix_maps: Vec<(String, String)>,
    /// 宏展开递归深度上限 (-fmacro-backtrace-limit=N, 默认 128)
    macro_depth_limit: usize,
    /// 收集在展开阶段遇到的 _Pragma 操作符, 待外层 &mut self 方法批量处理
    pending_pragmas: RefCell<Vec<(String, u32)>>,
    /// 本轮 expand_macros 实际展开过的宏名 (跨嵌套调用累积),
    /// 供第二轮重扫描作为禁用集延续 paint blue 语义
    expanded_macros: RefCell<FastStrSet>,
    /// paint-blue 占位符表。C11 6.10.3.4 要求被涂蓝的宏名 token「此后不可再被替换」，
    /// 即使它被代换进外层宏的替换体、在另一个禁用集里重扫也不得再展开。
    /// `disabled` 是一个按扫描层级传递的集合，外层重扫会丢掉内层的涂蓝信息：
    /// 内核 `drivers/scsi/esp_scsi.c` 的
    ///   `#define esp_read8(REG) esp->ops->esp_read8(esp, REG)`
    /// 在 `ESP_FAMILY(esp_read8(ESP_UID))` 里先作为实参展开（涂蓝），代换进
    /// ESP_FAMILY 替换体后重扫时禁用集换成了 {ESP_FAMILY}，成员名
    /// `esp_read8` 被当成新调用、收到 2 个实参 ⇒ 误报 E0211。
    /// 因此涂蓝时不在文本里写原名，而写 `\x03<idx>\x03` 占位符（含控制字符，
    /// 任何标识符扫描都不会把它读成标识符；
    /// 不能用 \x01/\x02 —— 那是 `handle_paste` 的保护标记，`substitute_params`
    /// 结尾会把它们从全文剔掉）。最外层展开结束时再按本表还原。
    painted_tokens: Vec<String>,
    /// expand_macros_map 的嵌套层数。只有最外层（=1）结束时才还原 paint-blue
    /// 占位符：tail_call / _Pragma 会在展开过程中再调一次 expand_macros_map，
    /// 它们返回的文本还要被外层继续拼接、拼接产物再被扫描，占位符必须保留到
    /// 最外层统一还原（用 EXPAND_DEPTH 判层不可靠：tail_call 故意把深度减 1）。
    map_expand_nesting: RefCell<u32>,
    /// 当前字符集/编码 (C23 #pragma locale)
    /// 支持: "UTF-8" (默认), "ASCII", "ISO-8859-1", "POSIX"
    charset: String,
    /// 当前源行文本 (原始, 未去注释), 用于诊断 source_line 附着。
    /// 诊断在产生时即带上正确文件的源码行, 避免 enrich_diags 从主文件
    /// 取同名行 (头文件中的 #error 不再显示主文件的注释行)。
    cur_source_line: Option<String>,
    /// `#pragma omp ...` 指令收集: (源文件, 源行号, 指令文本)
    openmp_pragmas: Vec<(String, u32, String)>,
    /// `#pragma GCC push_options` 的选项栈。
    ///
    /// dcc 没有函数级优化/ISA 选项状态（`#pragma GCC optimize` / `target` 的语义
    /// 面本就缺，见 `docs/reference/missing_features.md`），所以这里只做语义安全的
    /// 「成对接受 + 记账」：push 记下该处写下的选项文本，pop 弹出。留一栈是为了
    /// 将来把 `optimize`/`target` 接到函数级上下文时不必再改结构。
    /// 不配对的 pop 静默忽略（gcc 只发 warning，不阻断编译）。
    gcc_option_stack: Vec<String>,
    /// 已读入的 include 依赖: (canonical path, content hash)。
    /// 汇编模式: 若主文件为 .S/.s, 预处理时保留续接行的换行符,
    /// 使 GAS .macro 体内的语句边界不被合并到单行.
    asm_mode: bool,
    /// C++ 模式 (决定是否识别 raw 字符串; C 里 `R"(x)"` 不是 raw).
    cpp_mode: bool,
    /// 供头文件缓存的传递依赖校验 (include 图缓存): 缓存条目记录其
    /// 依赖闭包, 命中前逐个重读比对, 任一依赖变更即失效重处理。
    dep_hashes: Vec<(String, u64)>,
    /// 本轮编译内「路径 → 磁盘内容哈希」的记忆。`cache_deps_fresh` 原本对**每个**缓存
    /// 条目的依赖闭包重读重哈希：一个内核 TU 有 ~1300 个 include，而每个条目的闭包又是
    /// 几百个文件 ⇒ 上百万次全文件读+哈希（`perf` 在一冷读 `net/core/sock.c` 上量到
    /// 175 s，libc 的 `memcmp`/`memmove`/`malloc` 合计占一半）。一次编译内源文件不会变，
    /// 同一个路径只需读一次。
    dep_fresh_memo: RefCell<FastStrMap<u64>>,
    /// `deps` / `dep_hashes` 的「已收录」索引：去重原先是线性扫全表（同样是二次方）。
    deps_seen: RefCell<FastStrSet>,
    dep_hash_seen: RefCell<FastStrSet>,
    /// include-once 守卫快路径: canonical path -> (content_hash, guard 宏名)。
    /// 守卫宏已定义时整个文件可跳过处理 (等价于 #ifndef 为假)。
    once_guard: FastStrMap<(u64, Option<String>)>,
    /// 进程内 include 内容缓存: canonical path -> 已读取的 (text, hash, guard)。
    /// 同名头文件二次 include 时跳过 `fs::read`/解码/哈希, 直接复用文本。
    include_content_cache: FastStrMap<Arc<IncludeCacheEntry>>,
    /// 宏展开深度上限是否已发出警告 (每 TU 仅警告一次, 避免刷屏)
    depth_limit_warned: RefCell<bool>,
    /// #pragma GCC system_header: 剩余文件视为系统头文件, 抑制警告
    system_header: bool,
    /// #pragma GCC visibility 栈: 栈顶是当前符号可见性
    visibility_stack: Vec<String>,
    /// #pragma GCC visibility 变更历史: (行号, 可见性).
    /// 供 codegen 按位置查询符号可见性设置
    pub visibility_history: Vec<(u32, String)>,
    /// __BASE_FILE__: 主源文件名 (不随 #include 变化)
    base_file: String,
    /// __INCLUDE_LEVEL__: 当前 include 嵌套深度 (0 = 主文件)
    include_level: u32,
    /// 成功处理的 #include 数量 (供 profile 使用)
    include_count: u64,
    /// 宏展开次数 (供 profile 使用)
    macro_expand_count: u64,
    /// #pragma GCC poison: 被禁用的标识符集合.
    /// 后续预处理中遇到这些标识符时发出错误 (系统头文件中豁免).
    poisoned_ids: FastStrSet,
    /// 身份宏观察栈：每层一个 `IdentityScope`，`include_resolved_file` 进出时 push/pop，
    /// 弹出的子层并进父层（所父条目继承了子条目「曾在什么状态下生成」）。
    /// 栈底是主文件自己（不落盘，只汇合）。
    identity_scopes: RefCell<Vec<IdentityScope>>,
    /// 当前生效的行号重映射: (触发物理行号, 重映射后的行号)。
    /// `#line`/GNU 行标记只在**本文件**内生效，所以 `process_text` 进出时
    /// 保存/恢复（嵌套 include 不会把内层的重映射漏给外层）；`__LINE__` 与
    /// `line_map` 都按它算逻辑行号。
    line_remap: Option<(u32, u32)>,
    /// `-fpreprocessed`: 输入已预处理过，宏展开与 #define/#include/#if 一律停用，
    /// 只保留行标记、`#pragma` 与 `#error`/`#warning`（GCC 口径）。
    preprocessed_input: bool,
    /// -trigraphs: 启用 C89 trigraph 替换
    trigraphs: bool,
    /// 目标平台类型大小信息 (用于 sizeof/__alignof__ 求值)
    target_ptr_size: u8,
    target_int_size: u8,
    target_long_size: u8,
    target_llong_size: u8,
    /// 目标平台类型对齐信息
    target_ptr_align: u8,
    target_int_align: u8,
    target_long_align: u8,
    target_llong_align: u8,
    target_double_align: u8,
    /// include 路径解析缓存: (包含者目录, include_name, is_system) -> 解析结果。
    ///
    /// **包含者目录必须在键里**：引号形式按包含者所在目录优先解析，而内核里同名头
    /// 大量重名（`wlcore/conf.h` 与 `wl12xx/conf.h`、各驱动自己的 `io.h`/`debug.h`…）。
    /// 只按名字缓存时，第一个解析结果会被后续所有同名 include 复用（见 `find_include`）。
    include_cache: RefCell<HashMap<(PathBuf, String, bool), Option<PathBuf>>>,
    /// 宏展开复用缓冲区, 避免嵌套展开反复分配
    expand_buf: String,
    target_long_double_align: u8,
    /// typedef 映射表: 别名 -> 基础类型名
    typedef_map: HashMap<String, String>,
    /// 结构体/联合体大小信息: 类型名 -> 大小(字节)
    struct_sizes: HashMap<String, usize>,
    /// 结构体/联合体对齐信息: 类型名 -> 对齐(字节)
    struct_aligns: HashMap<String, usize>,
    /// -Wundef: #if 中出现未定义标识符时发出警告
    warn_undef: bool,
}

/// 诊断状态: 控制特定警告的开关
#[derive(Clone, Default)]
struct DiagState {
    /// ignored 的警告列表
    ignored: HashSet<String>,
    /// 视为错误的警告列表
    as_error: HashSet<String>,
}

struct CondState {
    /// 是否已有一个分支为 true
    any_true: bool,
    /// 当前分支是否激活
    active: bool,
    /// 是否见过 else
    saw_else: bool,
}

#[derive(Clone, Debug)]
pub struct MacroDef {
    params: Option<Vec<String>>, // None = object-like, Some = function-like
    body: String,
    /// 可变参数: true 表示末尾有 ...
    variadic: bool,
}

/// 跨指令延迟展开的缓冲动作 (va-arg-22):
/// 函数调用实参中间的 #define/#undef 立即执行, 但此前缓冲文本的
/// 宏展开延迟到 flush; 为按各行被读到的时点展开, 记录 undo 日志
/// (执行前/后的宏定义), flush 时逆序 undo → 逐段展开 → 顺序 replay。
struct BufferedDefine {
    /// 该指令之前切出的缓冲文本
    text: String,
    /// 与 text 各行对应的物理行号跨度
    spans: Vec<(u32, u32)>,
    /// 目标宏名
    name: String,
    /// 指令执行前的定义 (None = 未定义)
    prev: Option<MacroDef>,
    /// 指令执行后的定义 (None = 未定义)
    new: Option<MacroDef>,
}

/// 头文件处理期间的 `#pragma pack` 状态快照。
///
/// 命中缓存时头文件文本不再被扫一遍, 其中的 `#pragma pack(...)` 也就不会被
/// `handle_pragma_pack` 执行; 若不回放, `pack_history` 只留主文件那几条, 头文件里
/// 用 `#pragma pack(1)` 声明的结构体会按默认对齐重新布局 (内核 acpi 的
/// `struct acpi_table_fadt` 因此从 packed 0x114 变成 unpacked 0x148)。
#[derive(Default, Debug, Clone)]
struct PackCacheData {
    /// 进入头文件时的完整 pack 栈 (校验用: 入栈状态不同则缓存不可复用)
    entry_stack: Vec<Option<usize>>,
    /// 处理期间新增的事件, 行号相对头文件首行输出 (0-based)
    events: Vec<(u32, Option<usize>)>,
    /// 退出头文件时的完整 pack 栈
    exit_stack: Vec<Option<usize>>,
}

/// 头文件缓存内容: (guard 宏名, 宏列表, 依赖文件, (文件, hash), __COUNTER__ 消耗量,
/// line_map 子区间 (相对 out_start, file, src_start, count), 身份宏读数, pack 状态)
type MacroCacheData = (
    String,
    Vec<(String, MacroDef)>,
    Vec<String>,
    Vec<(String, u64)>,
    u32,
    Vec<(u32, String, u32, u32)>,
    Vec<(String, u64)>,
    PackCacheData,
);

/// 每个 TU 都不一样、但**只有少数头文件会看**的「身份宏」。
///
/// kbuild 给每个内核 TU 递 `-DKBUILD_MODFILE '"net/core/sock"' -DKBUILD_BASENAME '"sock"'
/// -DKBUILD_MODNAME '"sock"' -D__KBUILD_MODNAME=sock`，而旧版的预处理缓存键把**全部**宏的
/// 名字+参数+体都烘进键里（`hash_macro_state`）⇒ 每个内核 TU 的键都不同 ⇒ 那 ~1300 个
/// 头文件的缓存条目全 miss、全重写（实测冷读 `net/core/skbuff.c` 的 `-E` 要 137-170 s，
/// 而同一 TU 同一宏状态再跑只 2.96 s）——全树 ~1 万个对象因此要 8.5 天。
///
/// 现在的口径：这几个名字**不进键**（只参与「定没定义」的判定），但每个缓存条目会记下
/// 「本次展开真读过哪几个身份宏、当时它们折成什么」（`IDREAD` 段），命中时逐项校；
/// 子条目的读数并入父条目，所父条目的回放也不会拿着跳 TU 的值。从没读过身份宏的文件
/// 条目因此跳 TU 共享，而真读了它的（实测 `include/rdma/ib_verbs.h`、`include/kunit/test.h`、
/// `include/linux/moduleparam.h`）依旧逐 TU 分存——不是抹掉差异，而是把差异限到真看见它的地方。
pub const TU_IDENTITY_MACROS: &[&str] = &[
    "KBUILD_MODFILE",
    "KBUILD_BASENAME",
    "KBUILD_MODNAME",
    "__KBUILD_MODNAME",
];

/// 一个「文件展开层」内对身份宏的观察记录。用定长小表而不是 map：名单只有 4 个名字，
/// 而同一个名字在本层里可能被读到不同值（那种记 `conflicted`，该文件就不落缓存）。
#[derive(Default)]
struct IdentityScope {
    reads: Vec<(String, u64)>,
    conflicted: bool,
}

/// 进程内 include 内容缓存条目: 同一 TU 内重复 #include 同一文件时, 跳过
/// `fs::read`/`decode_source`/`hash_content`/`detect_include_guard`。`Arc`
/// 包裹保证嵌套 include 链中克隆条目零拷贝, 多个 include 共享同一份底层
/// 文本与计算结果。TU 编译期间文件不会变更, 所以不重新校验内容哈希。
struct IncludeCacheEntry {
    /// 解码后的源文本 (与原磁盘内容一致, 仅处理 BOM/EOL 转换)。
    /// `Arc<str>`: 命中内容缓存时 `text.clone()` 只加引用计数, 不再整份拷贝。
    text: Arc<str>,
    /// FNV-1a 哈希, 缓存键与依赖闭包共用
    content_hash: u64,
    /// 探测到的 include guard 宏名 (None = 非守卫或未识别)
    guard: Option<String>,
}

/// 预处理输出行号 → 源文件行号的映射区间
#[derive(Debug, Clone)]
pub struct LineSpan {
    /// 预处理输出中的起始行号 (1-based)
    pub out_start: u32,
    /// 源文件路径
    pub file: String,
    /// 源文件中的起始行号 (1-based)
    pub src_start: u32,
    /// 连续行数
    pub count: u32,
}

/// 预处理器输出: 包含文本与全部对 codegen 有影响的元数据
#[derive(Default)]
pub struct PreprocessOutput {
    /// 预处理后的源码
    pub text: String,
    /// 诊断信息
    pub diags: Vec<Diagnostic>,
    /// 成功打开过的 include 路径 (供 -MD/-MMD)
    pub deps: Vec<String>,
    /// #pragma pack 变更历史: (行号, 新对齐). 供 parser 按位置查询
    pub pack_history: Vec<(u32, Option<usize>)>,
    /// #pragma weak 记录的弱符号集合 (供 codegen 标记 weak 绑定)
    pub weak_symbols: std::collections::HashSet<String>,
    /// 当前字符集 (C23 #pragma locale)
    pub charset: String,
    /// 预处理结束时所有可见的宏定义 (供 -dM 输出来源)
    pub macros: Vec<(String, Option<Vec<String>>, bool, String)>,
    /// 行号映射区间: 预处理输出行号 → 源文件 (file, src_line)
    pub line_map: Vec<LineSpan>,
    /// `#pragma omp ...` 指令: (源文件, 源行号, 指令文本)。
    /// 无 -fopenmp 时 driver 忽略; 启用时用于收集 offload entry。
    pub openmp_pragmas: Vec<(String, u32, String)>,
    /// #pragma STDC FENV_ACCESS 状态: ON/DEFAULT 为 true, OFF 为 false.
    /// 供 codegen 决定是否对浮点操作插入 volatile 语义.
    pub fenv_access: bool,
    /// #pragma STDC FP_CONTRACT 状态: ON 为 true, OFF/DEFAULT 为 false.
    /// 供 codegen 决定是否允许收缩 `a*b+c` 为融合乘加.
    pub fp_contract: bool,
    /// #pragma STDC CX_LIMITED_RANGE 状态: ON 为 true, OFF/DEFAULT 为 false.
    /// 供 codegen 切换 _Complex 除法的有限范围公式.
    pub cx_limited_range: bool,
    /// #pragma GCC visibility 变更历史: (行号, 可见性).
    /// 供 codegen 按位置查询符号可见性设置
    pub visibility_history: Vec<(u32, String)>,
    /// 成功处理的 #include 数量 (供 profile 使用)
    pub include_count: u64,
    /// 宏展开次数 (供 profile 使用)
    pub macro_expand_count: u64,
}

/// 预编译头 (PCH) 选项。
///
/// PCH = PreCompiled Header: 把一或多个共享头文件的预处理结果 (展开文本 +
/// 宏表) 序列化到磁盘, 后续 TU 通过 `-fpch-include=path.pch` 在预处理起点
/// 直接加载, 跳过对共享头的重复词法+展开+条件求值。这是 GCC/Clang 长期
/// 使用的 PCH 思路的最小化实现: 没有 ast/ir 持久化 (dcc 一次性自举用不上),
/// 只复用 "preprocessor state snapshot" 部分, 跨 TU 共用。
#[derive(Debug, Clone, Default)]
pub struct PchOptions {
    /// `-fpch-include=<file>`: 预处理开始前先加载此 PCH。
    /// 加载成功时其保存的宏表 / 输出文本会作为基线, 然后继续处理 TU 源。
    /// 加载失败、损坏或与当前宏状态不兼容时仅发 warning, 并回退为
    /// 普通无 PCH 预处理路径。
    pub include: Option<String>,
    /// `-fpch-create=<file>`: 预处理完成后将当前状态 (输出文本 + 宏表)
    /// 序列化到此路径。`create_after` 为 true 时, 仅当 TU 主文件全部
    /// 处理成功才写出; 否则跳过以避免写出半状态 PCH。
    pub create: Option<String>,
    /// `-fpch-include-only=path.pch` 简化语义: 加载 PCH 并立即以
    /// `-E` 模式 dump 加载后的输出 (调试用)
    pub include_only: Option<String>,
}

/// PCH 文件格式 V1 的固定魔数/标记。
pub const PCH_MAGIC: &str = "DCC_PCH_V1";

/// PCH bundle: 一组共享头文件预处理的快照。
#[derive(Debug, Clone, Default)]
pub struct PchBundle {
    /// 来源 PCH 源 (即生成 PCH 时 -fpch-create 对应的源), 仅诊断用
    pub source: String,
    /// PCH 创建时的字符集 (与 TU 字符集不一致时给出 warning)
    pub charset: String,
    /// PCH 创建时的内容 hash (= 全部 -fpch-create 输入的拼接 hash)
    pub content_hash: u64,
    /// PCH 创建时的宏表 hash
    pub macro_hash: u64,
    /// 预处理输出文本 (即 dcc 内部分词+展开后的中间代码)
    pub output: String,
    /// PCH 内部保存的宏表
    pub macros: Vec<(String, MacroDef)>,
}

impl PchBundle {
    /// 序列化为 PCH 文件字节内容
    pub fn serialize(&self) -> String {
        let mut s = String::new();
        s.push_str(PCH_MAGIC);
        s.push('\n');
        s.push_str(&format!("SOURCE={}\n", Self::escape_kv(&self.source)));
        s.push_str(&format!("CHARSET={}\n", Self::escape_kv(&self.charset)));
        s.push_str(&format!("CONTENT_HASH={:x}\n", self.content_hash));
        s.push_str(&format!("MACRO_HASH={:x}\n", self.macro_hash));
        s.push_str(&format!("NUM_MACROS={}\n", self.macros.len()));
        s.push_str("=== MACROS ===\n");
        for (name, def) in &self.macros {
            let params_str = match &def.params {
                None => "-".to_string(),
                Some(p) => p.join(","),
            };
            let variadic_str = if def.variadic { "1" } else { "0" };
            s.push_str(&format!(
                "{}\t{}\t{}\t{}\n",
                Self::escape_kv(name),
                Self::escape_kv(&params_str),
                variadic_str,
                Self::escape_kv(&def.body),
            ));
        }
        s.push_str("=== OUTPUT ===\n");
        s.push_str(&self.output);
        if !self.output.ends_with('\n') {
            s.push('\n');
        }
        s.push_str("=== END ===\n");
        s
    }

    /// 解析 PCH 文件字节内容
    pub fn deserialize(s: &str) -> Result<Self, String> {
        if !s.starts_with(PCH_MAGIC) {
            return Err("not a dcc PCH file (magic mismatch)".to_string());
        }
        let mut bundle = PchBundle::default();
        let mut lines = s.lines();
        lines.next(); // skip magic

        let mut section = "";
        for line in lines {
            if line == "=== MACROS ===" {
                section = "macros";
                continue;
            }
            if line == "=== OUTPUT ===" {
                section = "output";
                continue;
            }
            if line == "=== END ===" {
                break;
            }
            if section.is_empty() {
                if let Some(v) = line.strip_prefix("SOURCE=") {
                    bundle.source = Self::unescape_kv(v);
                } else if let Some(v) = line.strip_prefix("CHARSET=") {
                    bundle.charset = Self::unescape_kv(v);
                } else if let Some(v) = line.strip_prefix("CONTENT_HASH=") {
                    bundle.content_hash = u64::from_str_radix(v, 16)
                        .map_err(|e| format!("bad content hash: {}", e))?;
                } else if let Some(v) = line.strip_prefix("MACRO_HASH=") {
                    bundle.macro_hash =
                        u64::from_str_radix(v, 16).map_err(|e| format!("bad macro hash: {}", e))?;
                }
                // NUM_MACROS 行仅做元信息, 读取宏表时不依赖
            } else if section == "macros" {
                if line.is_empty() {
                    continue;
                }
                let parts = Self::split_kv_tabs(line, 4);
                if parts.len() < 4 {
                    continue;
                }
                let name = Self::unescape_kv(&parts[0]);
                let params_str = Self::unescape_kv(&parts[1]);
                let variadic = parts[2] == "1";
                let body = Self::unescape_kv(&parts[3]);
                let params = if params_str == "-" {
                    None
                } else if params_str.is_empty() {
                    Some(vec![]) // 零参 function-like 宏
                } else {
                    Some(params_str.split(',').map(String::from).collect())
                };
                bundle.macros.push((
                    name,
                    MacroDef {
                        params,
                        body,
                        variadic,
                    },
                ));
            } else if section == "output" {
                if !bundle.output.is_empty() {
                    bundle.output.push('\n');
                }
                bundle.output.push_str(line);
            }
        }
        Ok(bundle)
    }

    /// 把一个 PCH bundle 注入到 Preprocessor 状态: 宏表 + 输出文本
    /// (作为 TU 主源前的"基线")
    pub fn apply(&self, pp: &mut Preprocessor) {
        for (name, def) in &self.macros {
            pp.set_macro(name.clone(), def.clone());
        }
        // 注入的是整批宏定义，摘要可能已按旧状态建立；直接作废，下次按全表重建。
        pp.macro_digest.set(None);
        pp.note_macro_change();
        if !self.output.is_empty() {
            // 用 /* dcc PCH: <source> */ 标记注入点, 便于诊断
            pp.push_out(&format!("/* dcc PCH: {} */\n", self.source));
            pp.push_out(&self.output);
            if !pp.out.ends_with('\n') {
                pp.push_out("\n");
            }
        }
    }

    /// 简单转义: 让 KV 行可承载 \n / \t / \\
    fn escape_kv(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        for c in s.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\t' => out.push_str("\\t"),
                '\r' => out.push_str("\\r"),
                _ => out.push(c),
            }
        }
        out
    }

    fn unescape_kv(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        let mut chars = s.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('\\') => out.push('\\'),
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    },
                    None => out.push('\\'),
                }
            } else {
                out.push(c);
            }
        }
        out
    }

    /// 按 N 次 \t 切分; 行末不足 N 段时, 用空串补齐
    fn split_kv_tabs(line: &str, n: usize) -> Vec<String> {
        let mut out = Vec::with_capacity(n);
        let mut start = 0;
        let mut count = 0;
        for (i, c) in line.char_indices() {
            if c == '\t' && count < n - 1 {
                out.push(line[start..i].to_string());
                start = i + 1;
                count += 1;
            }
        }
        out.push(line[start..].to_string());
        while out.len() < n {
            out.push(String::new());
        }
        out
    }
}

/// 无损地将源码字节解码为 UTF-8 字符串。
///
/// C 源文件的字符串/字符字面量允许包含任意执行字符集字节
/// (例如 "\377" 等价的原始 0xFF 字节), 不一定是合法 UTF-8。
/// dcc 内部管线以 UTF-8 字符串承载源码, 因此对无法按 UTF-8
/// 解码的字节序列, 逐字节映射到 Unicode 私有区码点 U+E000+b
/// (b 为原始字节 0x80..=0xFF); 词法/解析层在解码字符串与
/// 字符常量时再将该码点还原为原始字节。合法的 UTF-8 多字节
/// 序列保持原样透传。
pub fn decode_source(src: &[u8]) -> String {
    match std::str::from_utf8(src) {
        Ok(text) => text.to_string(),
        Err(_) => {
            let mut out = String::with_capacity(src.len() + 16);
            let mut rest = src;
            loop {
                match std::str::from_utf8(rest) {
                    Ok(text) => {
                        out.push_str(text);
                        break;
                    },
                    Err(e) => {
                        let valid = e.valid_up_to();
                        // 分段内必为合法 UTF-8 (Utf8Error 保证 valid_up_to 前有效)
                        out.push_str(unsafe { std::str::from_utf8_unchecked(&rest[..valid]) });
                        let bad_len = e.error_len().unwrap_or(rest.len() - valid);
                        for &b in &rest[valid..valid + bad_len] {
                            out.push(char::from_u32(0xE000 + b as u32).unwrap());
                        }
                        rest = &rest[valid + bad_len..];
                    },
                }
            }
            out
        },
    }
}

/// 检测字节序列是否为 PUA 映射码点 U+E080..=U+E0FF 的 UTF-8 编码
/// (EE 82/83 80..BF), 即某个非法源字节的占位符。
/// 返回还原后的原始字节。
#[inline]
pub fn pua_mapped_byte(bytes: &[u8], i: usize) -> Option<u8> {
    if i + 2 < bytes.len()
        && bytes[i] == 0xEE
        && (bytes[i + 1] == 0x82 || bytes[i + 1] == 0x83)
        && bytes[i + 2] & 0xC0 == 0x80
    {
        Some(0x80 | ((bytes[i + 1] & 1) << 6) | (bytes[i + 2] & 0x3F))
    } else {
        None
    }
}

/// `-U NAME` 在 `Config::defines` 里的编码（哨兵值）。
///
/// CLI 只有 `defines: Vec<(String, Option<String>)>` 一条通往预处理器的宏通道，
/// 而 `preprocess()` 有 127 个调用点，给它加参数等于改全仓测试。用一枚不可能由
/// `-D NAME=VALUE` 写出的值把「取消定义」编码进同一条有序列表，顺序语义也自然成立：
/// `-D FOO -U FOO` 删掉，`-U FOO -D FOO=2` 重新定义。
///
/// WHY 需要 `-U`: dcc 为内核源码容错预置了 `likely(x)` / `unlikely(x)` 函数宏
/// （见本文件 `define_builtin` 段），GCC 15.3 的 `profile-count.h` 恰恰把
/// `likely`/`unlikely` 用作成员函数名。不解除预置宏时
/// `static profile_probability unlikely ()` 被展开成 `static profile_probability ()`，
/// C++ 前端把它读成第二枚无参构造函数 ⇒ `redefinition of 'profile_probability'`，
/// 一次挡住 `xgcc` 需要的十几个 TU。用户显式 `-U` 必须能删掉**任何**宏，包括内置宏。
pub const DCC_UNDEF_SENTINEL: &str = "\u{1}dcc-undef-macro\u{1}";

/// 预处理一个 TU。
///
/// 参数列表刻意保持原样：它在全仓有 127 个调用点（多数在单元测试里），
/// 只给 driver 用的开关走 [`preprocess_with`]，免得每个调用点都改。
#[allow(clippy::too_many_arguments)]
pub fn preprocess(
    src: &[u8],
    file: &str,
    include_paths: &[PathBuf],
    system_paths: &[PathBuf],
    quote_paths: &[PathBuf],
    after_paths: &[PathBuf],
    defines: &[(String, Option<String>)],
    std_mode: StdMode,
    force_includes: &[String],
    freestanding: bool,
    pch_opts: &PchOptions,
    kernel_code_model: bool,
    short_wchar: bool,
    target: &TargetTriple,
    macro_prefix_maps: &[(String, String)],
    macro_depth_limit: usize,
    trigraphs: bool,
    warn_undef: bool,
    undef_builtins: bool,
    opt_level: u8,
) -> PreprocessOutput {
    preprocess_with(
        src,
        file,
        include_paths,
        system_paths,
        quote_paths,
        after_paths,
        defines,
        std_mode,
        force_includes,
        freestanding,
        pch_opts,
        kernel_code_model,
        short_wchar,
        target,
        macro_prefix_maps,
        macro_depth_limit,
        trigraphs,
        warn_undef,
        undef_builtins,
        opt_level,
        false,
    )
}

/// 与 [`preprocess`] 相同，外加 `preprocessed_input`（`-fpreprocessed`）。
///
/// `preprocessed_input = true` 时输入已经过一次预处理：不再展开宏，也不再执行
/// `#define`/`#undef`/`#include`/`#if` 一族（GCC 只保留行标记、`#pragma` 与
/// `#error`/`#warning`）。ccache/distcc 把 `.i` 直传编译器时就走这条。
#[allow(clippy::too_many_arguments)]
pub fn preprocess_with(
    src: &[u8],
    file: &str,
    include_paths: &[PathBuf],
    system_paths: &[PathBuf],
    quote_paths: &[PathBuf],
    after_paths: &[PathBuf],
    defines: &[(String, Option<String>)],
    std_mode: StdMode,
    force_includes: &[String],
    freestanding: bool,
    pch_opts: &PchOptions,
    kernel_code_model: bool,
    short_wchar: bool,
    target: &TargetTriple,
    macro_prefix_maps: &[(String, String)],
    macro_depth_limit: usize,
    trigraphs: bool,
    warn_undef: bool,
    undef_builtins: bool,
    opt_level: u8,
    preprocessed_input: bool,
) -> PreprocessOutput {
    // 源码允许字符串/字符字面量包含任意字节 (C 执行字符集语义),
    // 用无损 PUA 映射解码而非拒绝非 UTF-8 源文件。
    let text = decode_source(src);
    let base = Path::new(file)
        .parent()
        .unwrap_or(Path::new("."))
        .to_path_buf();
    // 编译日期/时间
    let (compile_date, compile_time) = Preprocessor::compile_datetime();
    // 解析 Target 以获取类型大小/对齐信息
    let target_resolved = crate::target::Target::resolve(target);
    let mut pp = Preprocessor {
        macros: HashMap::default(),
        expansion_cache: RefCell::new(crate::macro_tokens::ExpansionCache::default()),
        macro_version: Cell::new(0),
        macro_digest: Cell::new(None),
        token_macro_cache: RefCell::new(None),
        macro_change_log: RefCell::new(Vec::new()),
        include_paths: include_paths.to_vec(),
        system_paths: system_paths.to_vec(),
        quote_paths: quote_paths.to_vec(),
        after_paths: after_paths.to_vec(),
        pragma_once: HashSet::default(),
        diags: vec![],
        cond_stack: vec![],
        out: String::with_capacity(text.len()),
        out_lines: 0,
        line_map: Vec::new(),
        file: file.to_string(),
        base_dir: base,
        cur_line: 0,
        compile_date,
        compile_time,
        diag_stack: vec![],
        diag_state: DiagState::default(),
        cache_dir: Preprocessor::init_cache_dir(),
        in_comment: false,
        deps: Vec::new(),
        pack_stack: vec![None],
        pack_history: vec![(0, None)],
        macro_stack: HashMap::new(),
        weak_symbols: HashSet::new(),
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
        macro_prefix_maps: macro_prefix_maps.to_vec(),
        macro_depth_limit,
        counter: 0,
        pending_pragmas: RefCell::new(Vec::new()),
        expanded_macros: RefCell::new(HashSet::default()),
        painted_tokens: Vec::new(),
        map_expand_nesting: RefCell::new(0),
        charset: "UTF-8".to_string(),
        cur_source_line: None,
        openmp_pragmas: Vec::new(),
        gcc_option_stack: Vec::new(),
        dep_hashes: Vec::new(),
        dep_fresh_memo: RefCell::new(HashMap::default()),
        deps_seen: RefCell::new(HashSet::default()),
        dep_hash_seen: RefCell::new(HashSet::default()),
        once_guard: HashMap::default(),
        include_content_cache: HashMap::default(),
        depth_limit_warned: RefCell::new(false),
        system_header: false,
        visibility_stack: vec!["default".to_string()],
        visibility_history: Vec::new(),
        base_file: file.to_string(),
        include_level: 0,
        include_count: 0,
        macro_expand_count: 0,
        poisoned_ids: HashSet::default(),
        identity_scopes: RefCell::new(Vec::new()),
        asm_mode: file.ends_with(".S") || file.ends_with(".s"),
        cpp_mode: std_mode.is_cpp(),
        line_remap: None,
        preprocessed_input,
        trigraphs,
        // 从 Target 获取类型大小/对齐信息
        target_ptr_size: target_resolved.ptr_size,
        target_int_size: target_resolved.int_size,
        target_long_size: target_resolved.long_size,
        target_llong_size: target_resolved.llong_size,
        target_ptr_align: target_resolved.ptr_align,
        target_int_align: target_resolved.int_align,
        target_long_align: target_resolved.long_align,
        target_llong_align: target_resolved.llong_align,
        target_double_align: target_resolved.double_align,
        target_long_double_align: target_resolved.long_double_align,
        include_cache: RefCell::new(HashMap::new()),
        expand_buf: String::new(),
        typedef_map: HashMap::new(),
        struct_sizes: HashMap::new(),
        struct_aligns: HashMap::new(),
        warn_undef: false, // 默认关闭，下面根据参数设置
    };
    // 设置 -Wundef 选项
    pp.warn_undef = warn_undef;
    // 预定义宏
    pp.define_builtin("__DCC__", "1");
    // 架构相关宏 (根据 target 动态定义)
    // `-m32`/`-m16` 把 x86 的 ABI 换成 ILP32：指针/long 都降到 4 字节，
    // 且 `__x86_64__` 一族**必须消失**（gcc -m32 就是这样）。
    let x86_32 = target.is_x86_32_mode();
    let is_lp64 = !x86_32
        && matches!(target.arch, Arch::X86_64 | Arch::AArch64 | Arch::RiscV64 | Arch::Mips64);
    let is_big_endian = matches!(target.arch, Arch::Mips | Arch::Mips64);
    // 架构标识宏
    match target.arch {
        Arch::X86_64 => {
            if x86_32 {
                // 键为 `#ifndef __x86_64__` 圈住的 32 位专用序列（realmode 的
                // `verify_cpu.S` 就是这样）：这两个宏一错，整段汇编就没了。
                pp.define_builtin("__i386__", "1");
                pp.define_builtin("__i386", "1");
                pp.define_builtin("__code_model_32__", "1");
            } else {
                pp.define_builtin("__x86_64__", "1");
                pp.define_builtin("__x86_64", "1");
                pp.define_builtin("__amd64__", "1");
                pp.define_builtin("__amd64", "1");
                pp.define_builtin("__k8__", "1");
                pp.define_builtin("__k8", "1");
            }
        },
        Arch::AArch64 => {
            pp.define_builtin("__aarch64__", "1");
            pp.define_builtin("__ARM_ARCH", "8");
            pp.define_builtin("__ARM_NEON", "1");
            pp.define_builtin("__AARCH64EL__", "1");
        },
        Arch::RiscV64 => {
            pp.define_builtin("__riscv", "1");
            pp.define_builtin("__riscv_xlen", "64");
            pp.define_builtin("__riscv_integer_extension", "64");
        },
        Arch::RiscV32 => {
            pp.define_builtin("__riscv", "1");
            pp.define_builtin("__riscv_xlen", "32");
            pp.define_builtin("__riscv_integer_extension", "32");
        },
        Arch::Mips64 => {
            pp.define_builtin("__mips__", "1");
            pp.define_builtin("__mips64", "1");
            pp.define_builtin("__mips64__", "1");
            pp.define_builtin("__mips", "1");
            pp.define_builtin("_MIPS_ISA", "_MIPS_ISA_MIPS64");
            pp.define_builtin("__MIPSEB__", "1");
            pp.define_builtin("_MIPS_ISA", "_MIPS_ISA_MIPS64");
        },
        Arch::Mips => {
            pp.define_builtin("__mips__", "1");
            pp.define_builtin("__mips", "1");
            pp.define_builtin("_MIPS_ISA", "_MIPS_ISA_MIPS32");
            pp.define_builtin("__MIPSEB__", "1");
        },
        Arch::Arm => {
            pp.define_builtin("__arm__", "1");
            pp.define_builtin("__arm", "1");
            pp.define_builtin("__ARM_ARCH", "7");
            pp.define_builtin("__ARMEL__", "1");
            pp.define_builtin("__ARM_NEON", "1");
        },
    }
    // GCC 兼容宏
    pp.define_builtin("__USER_LABEL_PREFIX__", "");
    pp.define_builtin("__VERSION__", "\"13.2.0\"");
    // __OPTIMIZE__ 仅在启用优化时定义 (GCC 兼容)
    if opt_level > 0 {
        pp.define_builtin("__OPTIMIZE__", "1");
    }
    // __NO_INLINE__ 与它**互斥**：gcc 只在不做内联的 -O0 下定义它。
    // 旧实现无条件定义，于是 `-O2` 下两个宏同时成立（与 gcc 不符，且让任何
    // 按档位分流的头部看到错结论）。
    if opt_level == 0 {
        pp.define_builtin("__NO_INLINE__", "1");
    }
    // x86 段寄存器宏
    if matches!(target.arch, Arch::X86_64) {
        pp.define_builtin("__SEG_GS", "1");
        pp.define_builtin("__SEG_FS", "1");
    }
    // OS 宏
    match target.os {
        Os::Linux => {
            pp.define_builtin("__linux__", "1");
            pp.define_builtin("__unix__", "1");
        },
        Os::Freestanding => {
            // freestanding: 不定义 OS 宏
        },
        Os::Windows => {
            pp.define_builtin("_WIN32", "1");
            pp.define_builtin("__WIN32__", "1");
        },
        Os::Macos => {
            pp.define_builtin("__APPLE__", "1");
            pp.define_builtin("__MACH__", "1");
        },
    }
    // 数据模型宏
    if is_lp64 {
        pp.define_builtin("__LP64__", "1");
        pp.define_builtin("_LP64", "1");
    } else {
        pp.define_builtin("__ILP32__", "1");
        pp.define_builtin("_ILP32", "1");
    }
    pp.define_builtin("__ELF__", "1");
    pp.define_builtin("__STDC__", "1");
    // __STDC_VERSION__ 根据选择的 C 标准设置 (C++ 模式不定义)
    let stc_version = match std_mode {
        StdMode::C89 | StdMode::Gnu89 => None, // C89/C90 不定义 __STDC_VERSION__
        StdMode::C99 | StdMode::Gnu99 => Some("199901"),
        StdMode::C11 | StdMode::Gnu11 => Some("201112"),
        StdMode::C17 | StdMode::Gnu17 => Some("201710"),
        // C2Y 仍是草案：与 C23 同值（宿主 gcc 15 对 `-std=c2y` 也只给
        // 202311L 这一档，没有更新的数可报）。
        StdMode::C23 | StdMode::Gnu23 | StdMode::C2Y | StdMode::GnuC2Y => Some("202312L"),
        // C++ 模式不定义 __STDC_VERSION__
        _ => None,
    };
    if let Some(v) = stc_version {
        pp.define_builtin("__STDC_VERSION__", v);
    }
    // __cplusplus: C++ 模式定义, 值取决于标准版本
    if let Some(v) = std_mode.cplusplus_value() {
        pp.define_builtin("__cplusplus", v);
    }
    // 🔴 `D801`：`<stdnoreturn.h>` / `<stdalign.h>` 的**内容不是模式默认** —— gcc 只有
    // 源文件显式 `#include` 那两枚头时才定义 `noreturn` / `alignas` / `alignof`。
    // 修前这里按 StdMode 把三枚宏无条件塞进内建表（C11/C17 两枚、C23 又加 `noreturn`）
    // ⇒ 非 C23 档把普通标识符吃成宏（假收非法程序 / 反向过拒合法声明），
    // C23 档还与关键字打架。按宿主四档实测整段撤掉（`.work_tmp/st_d801/b_pre_*.jsonl`）；
    // 需要这两枚头的程序由源码自己 `#include`，本站不替它定义。
    // C23 字节序宏 (C23 7.1.1): 仅 C23 模式定义; 根据 target 字节序设置
    if matches!(std_mode, StdMode::C23 | StdMode::Gnu23 | StdMode::C2Y | StdMode::GnuC2Y) {
        pp.define_builtin("__STDC_ENDIAN_LITTLE__", "1234");
        pp.define_builtin("__STDC_ENDIAN_BIG__", "4321");
        if is_big_endian {
            pp.define_builtin("__STDC_ENDIAN_NATIVE__", "__STDC_ENDIAN_BIG__");
        } else {
            pp.define_builtin("__STDC_ENDIAN_NATIVE__", "__STDC_ENDIAN_LITTLE__");
        }
        // C23 <stdbit.h>: 版本宏
        pp.define_builtin("__STDC_VERSION_STDBIT_H__", "202312L");
        // C23 <stdbit.h> 位操作宏: 类型通用, 用 _Generic 分派到 builtin
        // stdc_count_ones: 计算 1 的位数 (popcount)
        pp.macros.insert(
            "stdc_count_ones_uc".to_string(),
            MacroDef {
                params: Some(vec!["x".to_string()]),
                body: "__builtin_popcount(x)".to_string(),
                variadic: false,
            },
        );
        pp.macros.insert(
            "stdc_count_ones_us".to_string(),
            MacroDef {
                params: Some(vec!["x".to_string()]),
                body: "__builtin_popcount(x)".to_string(),
                variadic: false,
            },
        );
        pp.macros.insert(
            "stdc_count_ones_ui".to_string(),
            MacroDef {
                params: Some(vec!["x".to_string()]),
                body: "__builtin_popcount(x)".to_string(),
                variadic: false,
            },
        );
        pp.macros.insert(
            "stdc_count_ones_ul".to_string(),
            MacroDef {
                params: Some(vec!["x".to_string()]),
                body: "__builtin_popcountl(x)".to_string(),
                variadic: false,
            },
        );
        pp.macros.insert(
            "stdc_count_ones_ull".to_string(),
            MacroDef {
                params: Some(vec!["x".to_string()]),
                body: "__builtin_popcountll(x)".to_string(),
                variadic: false,
            },
        );
        // stdc_count_zeros: 计算 0 的位数
        pp.macros.insert(
            "stdc_count_zeros_uc".to_string(),
            MacroDef {
                params: Some(vec!["x".to_string()]),
                body: "__builtin_popcount(~(x))".to_string(),
                variadic: false,
            },
        );
        pp.macros.insert(
            "stdc_count_zeros_us".to_string(),
            MacroDef {
                params: Some(vec!["x".to_string()]),
                body: "__builtin_popcount(~(x))".to_string(),
                variadic: false,
            },
        );
        pp.macros.insert(
            "stdc_count_zeros_ui".to_string(),
            MacroDef {
                params: Some(vec!["x".to_string()]),
                body: "__builtin_popcount(~(x))".to_string(),
                variadic: false,
            },
        );
        pp.macros.insert(
            "stdc_count_zeros_ul".to_string(),
            MacroDef {
                params: Some(vec!["x".to_string()]),
                body: "__builtin_popcountl(~(x))".to_string(),
                variadic: false,
            },
        );
        pp.macros.insert(
            "stdc_count_zeros_ull".to_string(),
            MacroDef {
                params: Some(vec!["x".to_string()]),
                body: "__builtin_popcountll(~(x))".to_string(),
                variadic: false,
            },
        );
        // stdc_bit_ceil: 向上取整到 2 的幂
        // stdc_bit_floor: 向下取整到 2 的幂
        // stdc_has_single_bit: 是否为 2 的幂
        pp.macros.insert(
            "stdc_has_single_bit_uc".to_string(),
            MacroDef {
                params: Some(vec!["x".to_string()]),
                body: "((x) && !((x) & ((x) - 1)))".to_string(),
                variadic: false,
            },
        );
        pp.macros.insert(
            "stdc_has_single_bit_us".to_string(),
            MacroDef {
                params: Some(vec!["x".to_string()]),
                body: "((x) && !((x) & ((x) - 1)))".to_string(),
                variadic: false,
            },
        );
        pp.macros.insert(
            "stdc_has_single_bit_ui".to_string(),
            MacroDef {
                params: Some(vec!["x".to_string()]),
                body: "((x) && !((x) & ((x) - 1)))".to_string(),
                variadic: false,
            },
        );
        pp.macros.insert(
            "stdc_has_single_bit_ul".to_string(),
            MacroDef {
                params: Some(vec!["x".to_string()]),
                body: "((x) && !((x) & ((x) - 1)))".to_string(),
                variadic: false,
            },
        );
        pp.macros.insert(
            "stdc_has_single_bit_ull".to_string(),
            MacroDef {
                params: Some(vec!["x".to_string()]),
                body: "((x) && !((x) & ((x) - 1)))".to_string(),
                variadic: false,
            },
        );
        // stdc_log2_floor: floor(log2(x))
        pp.macros.insert(
            "stdc_log2_floor_uc".to_string(),
            MacroDef {
                params: Some(vec!["x".to_string()]),
                body: "((x) ? 7 - __builtin_clz(x) : 0)".to_string(),
                variadic: false,
            },
        );
        pp.macros.insert(
            "stdc_log2_floor_us".to_string(),
            MacroDef {
                params: Some(vec!["x".to_string()]),
                body: "((x) ? 15 - __builtin_clz(x) : 0)".to_string(),
                variadic: false,
            },
        );
        pp.macros.insert(
            "stdc_log2_floor_ui".to_string(),
            MacroDef {
                params: Some(vec!["x".to_string()]),
                body: "((x) ? 31 - __builtin_clz(x) : 0)".to_string(),
                variadic: false,
            },
        );
        pp.macros.insert(
            "stdc_log2_floor_ul".to_string(),
            MacroDef {
                params: Some(vec!["x".to_string()]),
                body: "((x) ? (int)(sizeof(long)*8-1) - __builtin_clzl(x) : 0)".to_string(),
                variadic: false,
            },
        );
        pp.macros.insert(
            "stdc_log2_floor_ull".to_string(),
            MacroDef {
                params: Some(vec!["x".to_string()]),
                body: "((x) ? 63 - __builtin_clzll(x) : 0)".to_string(),
                variadic: false,
            },
        );
        // stdc_log2_ceil: ceil(log2(x))
        pp.macros.insert(
            "stdc_log2_ceil_uc".to_string(),
            MacroDef {
                params: Some(vec!["x".to_string()]),
                body: "((x) <= 1 ? 0 : stdc_log2_floor_uc((x) - 1) + 1)".to_string(),
                variadic: false,
            },
        );
        pp.macros.insert(
            "stdc_log2_ceil_us".to_string(),
            MacroDef {
                params: Some(vec!["x".to_string()]),
                body: "((x) <= 1 ? 0 : stdc_log2_floor_us((x) - 1) + 1)".to_string(),
                variadic: false,
            },
        );
        pp.macros.insert(
            "stdc_log2_ceil_ui".to_string(),
            MacroDef {
                params: Some(vec!["x".to_string()]),
                body: "((x) <= 1 ? 0 : stdc_log2_floor_ui((x) - 1) + 1)".to_string(),
                variadic: false,
            },
        );
        pp.macros.insert(
            "stdc_log2_ceil_ul".to_string(),
            MacroDef {
                params: Some(vec!["x".to_string()]),
                body: "((x) <= 1 ? 0 : stdc_log2_floor_ul((x) - 1) + 1)".to_string(),
                variadic: false,
            },
        );
        pp.macros.insert(
            "stdc_log2_ceil_ull".to_string(),
            MacroDef {
                params: Some(vec!["x".to_string()]),
                body: "((x) <= 1 ? 0 : stdc_log2_floor_ull((x) - 1) + 1)".to_string(),
                variadic: false,
            },
        );
    }
    if freestanding {
        // 独立 (freestanding) 实现: C11 4/6 允许省略 <stdatomic.h>,
        // 必须定义 __STDC_NO_ATOMICS__=1. 不预置 atomic_* 宏
        // (与 Linux 内核同名 inline 函数冲突, 见 注释).
        pp.define_builtin("__STDC_HOSTED__", "0");
        pp.define_builtin("__STDC_NO_ATOMICS__", "1");
    } else {
        pp.define_builtin("__STDC_HOSTED__", "1");
    }
    // C11/C23 Unicode 支持声明 (ISO/IEC 10646:2020)
    // __STDC_UTF_16__: char16_t 使用 UTF-16 编码
    // __STDC_UTF_32__: char32_t 使用 UTF-32 编码
    pp.define_builtin("__STDC_UTF_16__", "1");
    pp.define_builtin("__STDC_UTF_32__", "1");
    // C11 7.20.2.4: wchar_t 使用 Unicode (ISO/IEC 10646)
    pp.define_builtin("__STDC_ISO_10646__", "201706L");
    // C11 Annex F: IEC 60559 浮点标准合规 (IEEE 754)
    // x86_64 使用 IEEE 754 double/float, 始终合规
    if !freestanding {
        pp.define_builtin("__STDC_IEC_559__", "1");
        pp.define_builtin("__STDC_IEC_559_COMPLEX__", "1");
    }
    // offsetof 宏: 使用 __builtin_offsetof 实现
    // 标准库 <stddef.h> 应定义 offsetof, 编译器预置以保证可用性
    pp.macros.insert(
        "offsetof".to_string(),
        MacroDef {
            params: Some(vec!["__type".to_string(), "__member".to_string()]),
            body: "__builtin_offsetof(__type, __member)".to_string(),
            variadic: false,
        },
    );
    pp.define_builtin("NULL", "((void*)0)");
    // GCC 兼容宏 (Linux 内核头文件大量使用)
    pp.define_builtin("__GNUC__", "13");
    pp.define_builtin("__GNUC_MINOR__", "2");
    pp.define_builtin("__GNUC_PATCHLEVEL__", "0");
    pp.define_builtin("__GNUC_STDC_INLINE__", "1");
    // Clang 兼容宏: 许多代码用 #ifdef __clang__ 区分 GCC/Clang 路径
    pp.define_builtin("__clang__", "1");
    pp.define_builtin("__clang_major__", "18");
    pp.define_builtin("__clang_minor__", "1");
    pp.define_builtin("__clang_patchlevel__", "0");
    // `__has_include` / `__has_include_next` 同时是**运算符**和**预定义宏**：
    // 运算符形态由 `replace_has_include{,_next}` 在 #if 求值前展开；宏形态只用于
    // `#ifdef`/`#ifndef` 判定。GCC/Clang 都把它登记成宏，dcc 旧实现只在 #if 里
    // 识别运算符，于是 `#ifndef __has_include` 判定为真。内核
    // `security/landlock/setup.c:43` 的编译器守卫会因此走 `WARN_ON_ONCE(1);
    // return;`，打印警告并跳过 errata 表初始化。
    pp.define_builtin("__has_include", "1");
    pp.define_builtin("__has_include_next", "1");
    pp.define_builtin("__GXX_ABI_VERSION", "1017");
    pp.define_builtin("__CHAR_BIT__", "8");
    pp.define_builtin("__SCHAR_MAX__", "127");
    pp.define_builtin("__SHRT_MAX__", "32767");
    pp.define_builtin("__INT_MAX__", "2147483647");
    // 根据数据模型设置 long/pointer/size_t 相关极限值
    if is_lp64 {
        pp.define_builtin("__LONG_MAX__", "9223372036854775807L");
        pp.define_builtin("__ULONG_MAX__", "18446744073709551615UL");
        pp.define_builtin("__SIZE_MAX__", "18446744073709551615UL");
        pp.define_builtin("__PTRDIFF_MAX__", "9223372036854775807L");
    } else {
        pp.define_builtin("__LONG_MAX__", "2147483647L");
        pp.define_builtin("__ULONG_MAX__", "4294967295UL");
        pp.define_builtin("__SIZE_MAX__", "4294967295U");
        pp.define_builtin("__PTRDIFF_MAX__", "2147483647");
    }
    pp.define_builtin("__LONG_LONG_MAX__", "9223372036854775807LL");
    pp.define_builtin("__UINT_MAX__", "4294967295U");
    pp.define_builtin("__ORDER_LITTLE_ENDIAN__", "1234");
    pp.define_builtin("__ORDER_BIG_ENDIAN__", "4321");
    if is_big_endian {
        pp.define_builtin("__BYTE_ORDER__", "__ORDER_BIG_ENDIAN__");
    } else {
        pp.define_builtin("__BYTE_ORDER__", "__ORDER_LITTLE_ENDIAN__");
    }
    // 根据数据模型设置大小宏
    if is_lp64 {
        pp.define_builtin("__SIZEOF_POINTER__", "8");
        pp.define_builtin("__SIZEOF_LONG__", "8");
    } else {
        pp.define_builtin("__SIZEOF_POINTER__", "4");
        pp.define_builtin("__SIZEOF_LONG__", "4");
    }
    pp.define_builtin("__SIZEOF_INT__", "4");
    pp.define_builtin("__SIZEOF_SHORT__", "2");
    pp.define_builtin("__SIZEOF_LONG_LONG__", "8");
    if is_lp64 {
        pp.define_builtin("__SIZEOF_SIZE_T__", "8");
        pp.define_builtin("__SIZEOF_PTRDIFF_T__", "8");
        pp.define_builtin("__SIZEOF_INT128__", "16");
        pp.define_builtin("__INT128_TYPE__", "__int128");
        pp.define_builtin("__UINT128_TYPE__", "__uint128_t");
        pp.define_builtin("__SIZE_TYPE__", "long unsigned int");
        pp.define_builtin("__PTRDIFF_TYPE__", "long int");
    } else {
        pp.define_builtin("__SIZEOF_SIZE_T__", "4");
        pp.define_builtin("__SIZEOF_PTRDIFF_T__", "4");
        pp.define_builtin("__SIZE_TYPE__", "unsigned int");
        pp.define_builtin("__PTRDIFF_TYPE__", "int");
    }
    pp.define_builtin("__SIZEOF_FLOAT128__", "16");
    // 浮点 sizeof 宏 (GCC 预定义): float=4 / double=8 与数据模型无关;
    // dcc 的 long double 是 128-bit (binary128 / Float128), 与上面的
    // __SIZEOF_FLOAT128__ 同宽。缺 __SIZEOF_LONG_DOUBLE__ 会让依赖它的
    // `#if __SIZEOF_LONG_DOUBLE__ == 16` 把未定义宏当 0 判假、整段被裁掉
    // (gcc.dg torture/pr58416 即此: 赋值分支不进 ⇒ union 留 0 ⇒ 校验 abort)。
    pp.define_builtin("__SIZEOF_FLOAT__", "4");
    pp.define_builtin("__SIZEOF_DOUBLE__", "8");
    // x86-32 的 long double 是 80 位（12 字节）——与 gcc -m32/-m16 一致。
    // dcc 自己的 x86_64 ABI 是 binary128（16 字节），只在 32 位预定义口径上分叉。
    pp.define_builtin("__SIZEOF_LONG_DOUBLE__", if x86_32 { "12" } else { "16" });
    pp.define_builtin("__WCHAR_TYPE__", if short_wchar { "short unsigned int" } else { "int" });
    pp.define_builtin("__WINT_TYPE__", "unsigned int");
    // `sizeof-macros-1.c` 直问这两枚（gcc 也预定义）；缺了会退化成未声明+ 文件作用域 VLA 两句
    pp.define_builtin("__SIZEOF_WCHAR_T__", if short_wchar { "2" } else { "4" });
    pp.define_builtin("__SIZEOF_WINT_T__", "4");
    if short_wchar {
        pp.define_builtin("__WCHAR_MAX__", "65535");
        pp.define_builtin("__WCHAR_MIN__", "0");
    } else {
        pp.define_builtin("__WCHAR_MAX__", "2147483647");
        pp.define_builtin("__WCHAR_MIN__", "(-2147483647 - 1)");
    }
    if is_lp64 {
        pp.define_builtin("__INTMAX_TYPE__", "long int");
        pp.define_builtin("__UINTMAX_TYPE__", "long unsigned int");
        pp.define_builtin("__INT64_TYPE__", "long int");
        pp.define_builtin("__UINT64_TYPE__", "long unsigned int");
    } else {
        pp.define_builtin("__INTMAX_TYPE__", "long long int");
        pp.define_builtin("__UINTMAX_TYPE__", "long long unsigned int");
        pp.define_builtin("__INT64_TYPE__", "long long int");
        pp.define_builtin("__UINT64_TYPE__", "long long unsigned int");
    }
    pp.define_builtin("__INT32_TYPE__", "int");
    pp.define_builtin("__UINT32_TYPE__", "unsigned int");
    pp.define_builtin("__INT16_TYPE__", "short int");
    pp.define_builtin("__UINT16_TYPE__", "short unsigned int");
    pp.define_builtin("__INT8_TYPE__", "signed char");
    pp.define_builtin("__UINT8_TYPE__", "unsigned char");
    // LEAST 类型宏 (GCC 兼容): x86_64 上 LEAST 与精确宽度相同
    pp.define_builtin("__INT_LEAST8_TYPE__", "signed char");
    pp.define_builtin("__UINT_LEAST8_TYPE__", "unsigned char");
    pp.define_builtin("__INT_LEAST16_TYPE__", "short int");
    pp.define_builtin("__UINT_LEAST16_TYPE__", "short unsigned int");
    pp.define_builtin("__INT_LEAST32_TYPE__", "int");
    pp.define_builtin("__UINT_LEAST32_TYPE__", "unsigned int");
    if is_lp64 {
        pp.define_builtin("__INT_LEAST64_TYPE__", "long int");
        pp.define_builtin("__UINT_LEAST64_TYPE__", "long unsigned int");
    } else {
        pp.define_builtin("__INT_LEAST64_TYPE__", "long long int");
        pp.define_builtin("__UINT_LEAST64_TYPE__", "long long unsigned int");
    }
    // 整型极限值宏 (GCC 兼容, x86_64 LP64)
    // 固定宽度有符号最大值
    pp.define_builtin("__INT8_MAX__", "127");
    pp.define_builtin("__INT16_MAX__", "32767");
    pp.define_builtin("__INT32_MAX__", "2147483647");
    if is_lp64 {
        pp.define_builtin("__INT64_MAX__", "9223372036854775807L");
    } else {
        pp.define_builtin("__INT64_MAX__", "9223372036854775807LL");
    }
    // 固定宽度有符号最小值 (GCC 风格: 用减法避免词法分析歧义)
    pp.define_builtin("__INT8_MIN__", "(-__INT8_MAX__ - 1)");
    pp.define_builtin("__INT16_MIN__", "(-__INT16_MAX__ - 1)");
    pp.define_builtin("__INT32_MIN__", "(-__INT32_MAX__ - 1)");
    pp.define_builtin("__INT64_MIN__", "(-__INT64_MAX__ - 1)");
    // 固定宽度无符号最大值
    pp.define_builtin("__UINT8_MAX__", "255");
    pp.define_builtin("__UINT16_MAX__", "65535");
    pp.define_builtin("__UINT32_MAX__", "4294967295U");
    if is_lp64 {
        pp.define_builtin("__UINT64_MAX__", "18446744073709551615UL");
    } else {
        pp.define_builtin("__UINT64_MAX__", "18446744073709551615ULL");
    }
    // intmax_t / uintmax_t 极限
    if is_lp64 {
        pp.define_builtin("__INTMAX_MAX__", "9223372036854775807L");
        pp.define_builtin("__UINTMAX_MAX__", "18446744073709551615UL");
    } else {
        pp.define_builtin("__INTMAX_MAX__", "9223372036854775807LL");
        pp.define_builtin("__UINTMAX_MAX__", "18446744073709551615ULL");
    }
    pp.define_builtin("__INTMAX_MIN__", "(-__INTMAX_MAX__ - 1)");
    // intptr_t / uintptr_t 极限
    if is_lp64 {
        pp.define_builtin("__INTPTR_TYPE__", "long int");
        pp.define_builtin("__UINTPTR_TYPE__", "long unsigned int");
        pp.define_builtin("__INTPTR_MAX__", "9223372036854775807L");
        pp.define_builtin("__UINTPTR_MAX__", "18446744073709551615UL");
    } else {
        pp.define_builtin("__INTPTR_TYPE__", "int");
        pp.define_builtin("__UINTPTR_TYPE__", "unsigned int");
        pp.define_builtin("__INTPTR_MAX__", "2147483647");
        pp.define_builtin("__UINTPTR_MAX__", "4294967295U");
    }
    pp.define_builtin("__INTPTR_MIN__", "(-__INTPTR_MAX__ - 1)");
    // wint_t 极限 (x86_64: unsigned int)
    pp.define_builtin("__WINT_MAX__", "4294967295U");
    pp.define_builtin("__WINT_MIN__", "0U");
    // least 系列 (int_leastN = intN 在所有架构上)
    pp.define_builtin("__INT_LEAST8_MAX__", "127");
    pp.define_builtin("__INT_LEAST8_MIN__", "(-__INT_LEAST8_MAX__ - 1)");
    pp.define_builtin("__INT_LEAST16_MAX__", "32767");
    pp.define_builtin("__INT_LEAST16_MIN__", "(-__INT_LEAST16_MAX__ - 1)");
    pp.define_builtin("__INT_LEAST32_MAX__", "2147483647");
    pp.define_builtin("__INT_LEAST32_MIN__", "(-__INT_LEAST32_MAX__ - 1)");
    if is_lp64 {
        pp.define_builtin("__INT_LEAST64_MAX__", "9223372036854775807L");
    } else {
        pp.define_builtin("__INT_LEAST64_MAX__", "9223372036854775807LL");
    }
    pp.define_builtin("__INT_LEAST64_MIN__", "(-__INT_LEAST64_MAX__ - 1)");
    pp.define_builtin("__UINT_LEAST8_MAX__", "255");
    pp.define_builtin("__UINT_LEAST16_MAX__", "65535");
    pp.define_builtin("__UINT_LEAST32_MAX__", "4294967295U");
    if is_lp64 {
        pp.define_builtin("__UINT_LEAST64_MAX__", "18446744073709551615UL");
    } else {
        pp.define_builtin("__UINT_LEAST64_MAX__", "18446744073709551615ULL");
    }
    // fast 系列类型宏 (GCC 兼容): x86_64 LP64 上 int_fast16/32/64 = long int,
    // x86-32 ILP32 上 int_fast16/32 = int、int_fast64 = long long。
    // 缺少这组 __INT_FAST*_TYPE__ 会让 gcc.dg/format/format.h 这类直接用
    // 预定义宏构造 stdint typedef 的用例整片编译失败。
    pp.define_builtin("__INT_FAST8_TYPE__", "signed char");
    pp.define_builtin("__UINT_FAST8_TYPE__", "unsigned char");
    if is_lp64 {
        pp.define_builtin("__INT_FAST16_TYPE__", "long int");
        pp.define_builtin("__INT_FAST32_TYPE__", "long int");
        pp.define_builtin("__INT_FAST64_TYPE__", "long int");
        pp.define_builtin("__UINT_FAST16_TYPE__", "long unsigned int");
        pp.define_builtin("__UINT_FAST32_TYPE__", "long unsigned int");
        pp.define_builtin("__UINT_FAST64_TYPE__", "long unsigned int");
    } else {
        pp.define_builtin("__INT_FAST16_TYPE__", "int");
        pp.define_builtin("__INT_FAST32_TYPE__", "int");
        pp.define_builtin("__INT_FAST64_TYPE__", "long long int");
        pp.define_builtin("__UINT_FAST16_TYPE__", "unsigned int");
        pp.define_builtin("__UINT_FAST32_TYPE__", "unsigned int");
        pp.define_builtin("__UINT_FAST64_TYPE__", "long long unsigned int");
    }
    // fast 系列: LP64 上 int_fast16/32/64 = long int; ILP32 上 = long long
    pp.define_builtin("__INT_FAST8_MAX__", "127");
    pp.define_builtin("__INT_FAST8_MIN__", "(-__INT_FAST8_MAX__ - 1)");
    if is_lp64 {
        pp.define_builtin("__INT_FAST16_MAX__", "9223372036854775807L");
        pp.define_builtin("__INT_FAST32_MAX__", "9223372036854775807L");
        pp.define_builtin("__INT_FAST64_MAX__", "9223372036854775807L");
    } else {
        // ILP32: fast16/fast32 是 int, fast64 才是 long long。
        pp.define_builtin("__INT_FAST16_MAX__", "2147483647");
        pp.define_builtin("__INT_FAST32_MAX__", "2147483647");
        pp.define_builtin("__INT_FAST64_MAX__", "9223372036854775807LL");
    }
    pp.define_builtin("__INT_FAST16_MIN__", "(-__INT_FAST16_MAX__ - 1)");
    pp.define_builtin("__INT_FAST32_MIN__", "(-__INT_FAST32_MAX__ - 1)");
    pp.define_builtin("__INT_FAST64_MIN__", "(-__INT_FAST64_MAX__ - 1)");
    pp.define_builtin("__UINT_FAST8_MAX__", "255");
    if is_lp64 {
        pp.define_builtin("__UINT_FAST16_MAX__", "18446744073709551615UL");
        pp.define_builtin("__UINT_FAST32_MAX__", "18446744073709551615UL");
        pp.define_builtin("__UINT_FAST64_MAX__", "18446744073709551615UL");
    } else {
        pp.define_builtin("__UINT_FAST16_MAX__", "4294967295U");
        pp.define_builtin("__UINT_FAST32_MAX__", "4294967295U");
        pp.define_builtin("__UINT_FAST64_MAX__", "18446744073709551615ULL");
    }
    // 原子内存序常量 (GCC __atomic 内置函数用)
    pp.define_builtin("__ATOMIC_RELAXED", "0");
    pp.define_builtin("__ATOMIC_CONSUME", "1");
    pp.define_builtin("__ATOMIC_ACQUIRE", "2");
    pp.define_builtin("__ATOMIC_RELEASE", "3");
    pp.define_builtin("__ATOMIC_ACQ_REL", "4");
    pp.define_builtin("__ATOMIC_SEQ_CST", "5");
    // GCC 兼容的额外预定义宏 (补齐)
    // x86_64 架构别名已在上方架构宏部分定义
    // x86_64 特有特性宏 (SSE/MMX/CET)
    if target.arch == Arch::X86_64 {
        pp.define_builtin("__SSE2__", "1");
        pp.define_builtin("__SSE2_MATH__", "1");
        pp.define_builtin("__SSE_MATH__", "1");
        pp.define_builtin("__SSE__", "1");
        pp.define_builtin("__MMX__", "1");
        // CET 头 (cet.h) 依赖这个 feature 宏
        pp.define_builtin("__CET__", "0");
    }
    // 链接/平台相关
    pp.define_builtin("__USER_LABEL_PREFIX__", "");
    pp.define_builtin("__VERSION__", "dcc 0.1");
    // __TIMESTAMP__ / __BASE_FILE__ 推迟到宏展开阶段按需生成
    // (避免编译日期/时间/源路径被冻结进缓存)
    // __OPTIMIZE__ / __NO_INLINE__ 的定义在上方「GCC 兼容宏」那一段（按 opt_level
    // 互斥），此处不得再定一份：这里曾是影子副本，会把上面的档位判据无条件盖掉。
    // (保留这段注释是因为历史理由: Linux 内核头用 #ifdef __OPTIMIZE__ 门控
    //  __compiletime_assert，需要死代码消除才能成立。)
    pp.define_builtin("__OPTIMIZE_SIZE__", "0");
    pp.define_builtin("__FINITE_MATH_ONLY__", "1");
    pp.define_builtin("__PIC__", "2");
    pp.define_builtin("__PIE__", "2");
    if kernel_code_model {
        pp.define_builtin("__code_model_kernel__", "1");
    } else {
        pp.define_builtin("__code_model_small__", "1");
    }
    // x86_64 段寄存器宏
    if target.arch == Arch::X86_64 {
        pp.define_builtin("__SEG_GS", "1");
        pp.define_builtin("__SEG_FS", "1");
    }
    // __GLIBC__ / __GLIBC_MINOR__ 由 libc 头自动提供, 但 dcc 不强制
    // (内核构建通常带 nolibc, 不需要); 用户可在 -D 中手动设置
    // __COUNTER__ / __INCLUDE_LEVEL__ 在宏展开阶段特殊处理
    // (不放入 macros, 避免被通用替换逻辑误吃)
    // <stdatomic.h> 内建宏定义 (C11): 仅在 hosted 模式预置。
    // freestanding 模式 (__STDC_NO_ATOMICS__=1) 不预置 — Linux 内核自带
    // 同名的 atomic_* / atomic_thread_fence / kill_dependency 内联函数与宏,
    // 预置会与它们冲突 (见上方 __STDC_NO_ATOMICS__ 注释)。
    if !freestanding {
        pp.define_builtin("memory_order_relaxed", "0");
        pp.define_builtin("memory_order_consume", "1");
        pp.define_builtin("memory_order_acquire", "2");
        pp.define_builtin("memory_order_release", "3");
        pp.define_builtin("memory_order_acq_rel", "4");
        pp.define_builtin("memory_order_seq_cst", "5");
        // 原子类型 (简化: 展开为等价非原子类型, _Atomic 由类型系统处理)
        pp.define_builtin("atomic_int", "int");
        pp.define_builtin("atomic_uint", "unsigned int");
        pp.define_builtin("atomic_long", "long");
        pp.define_builtin("atomic_ulong", "unsigned long");
        pp.define_builtin("atomic_llong", "long long");
        pp.define_builtin("atomic_ullong", "unsigned long long");
        pp.define_builtin("atomic_short", "short");
        pp.define_builtin("atomic_ushort", "unsigned short");
        pp.define_builtin("atomic_char", "char");
        pp.define_builtin("atomic_schar", "signed char");
        pp.define_builtin("atomic_uchar", "unsigned char");
        pp.define_builtin("atomic_bool", "_Bool");
        pp.define_builtin("atomic_wchar_t", "int");
        // C11 7.17.6 其余强制类型宏 (与 __INTMAX_TYPE__/__UINTMAX_TYPE__ 对应)
        pp.define_builtin("atomic_char16_t", "unsigned short");
        pp.define_builtin("atomic_char32_t", "unsigned int");
        if is_lp64 {
            pp.define_builtin("atomic_intptr", "long");
            pp.define_builtin("atomic_uintptr", "unsigned long");
            pp.define_builtin("atomic_size_t", "unsigned long");
            pp.define_builtin("atomic_ptrdiff_t", "long");
            pp.define_builtin("atomic_intmax_t", "long int");
            pp.define_builtin("atomic_uintmax_t", "long unsigned int");
        } else {
            pp.define_builtin("atomic_intptr", "int");
            pp.define_builtin("atomic_uintptr", "unsigned int");
            pp.define_builtin("atomic_size_t", "unsigned int");
            pp.define_builtin("atomic_ptrdiff_t", "int");
            pp.define_builtin("atomic_intmax_t", "long long int");
            pp.define_builtin("atomic_uintmax_t", "long long unsigned int");
        }
        pp.define_builtin("atomic_float", "float");
        pp.define_builtin("atomic_double", "double");
        pp.define_builtin("atomic_long_double", "long double");
        // kill_dependency: 返回参数
        pp.macros.insert(
            "kill_dependency".to_string(),
            MacroDef {
                params: Some(vec!["y".to_string()]),
                body: "(y)".to_string(),
                variadic: false,
            },
        );
        // atomic_thread_fence: 跨线程全屏障, emit  mfence + lock 序
        // 对应 GCC __atomic_thread_fence(MEMORY_ORDER): hardware fence
        // 注: dcc 当前不跨函数优化, 整个函数都是一应连续. 主依赖
        // codegen 把 __ATOMIC_SEQ_CST 序列化为 mfence 序列.
        // 实现: emit 一个 volatile 空 asm + memory 寄存器clobber, 防止
        // 编译器重排外尧访存. 这只是编译器屏障 (ompiler barrier),
        // 不是硬件屏障; 硬件序由 mfence 等交互.
        pp.macros.insert(
            "atomic_thread_fence".to_string(),
            MacroDef {
                params: Some(vec!["order".to_string()]),
                body: "__asm__ volatile(\"\" ::: \"memory\")".to_string(),
                variadic: false,
            },
        );
        // atomic_signal_fence: 编译期屏障, 防止编译器重排. 不同于
        // atomic_thread_fence, 不需要硬件序, 只需阻止本地优化.
        // 实现: 空 asm volatile 块 + memory 寄存器clobber.
        pp.macros.insert(
            "atomic_signal_fence".to_string(),
            MacroDef {
                params: Some(vec!["order".to_string()]),
                body: "__asm__ volatile(\"\" ::: \"memory\")".to_string(),
                variadic: false,
            },
        );
        // 注意: 不预置 atomic_store/atomic_fetch_add 等 C11 stdatomic 宏。
        // Linux 内核 atomic-instrumented.h 等同名 inline 函数会被误展开
        // （如 atomic_fetch_add(i,v) → __atomic_fetch_add(i,v,5) 破坏声明）。
        // __atomic_* 内建与 __ATOMIC_* 常量仍保留，供显式调用。
        // 不要在 hosted 模式下预置它们 (会破坏 glibc/userspace 中同名函数/宏的调用).
        // C11 7.17.6: ATOMIC_*_LOCK_FREE 宏 — 0=never, 1=always, 2=sometimes
        // x86_64 上所有标准整数原子类型均用原生指令实现，始终 lock-free。
        pp.define_builtin("ATOMIC_BOOL_LOCK_FREE", "1");
        pp.define_builtin("ATOMIC_CHAR_LOCK_FREE", "1");
        pp.define_builtin("ATOMIC_CHAR16_T_LOCK_FREE", "1");
        pp.define_builtin("ATOMIC_CHAR32_T_LOCK_FREE", "1");
        pp.define_builtin("ATOMIC_WCHAR_T_LOCK_FREE", "1");
        pp.define_builtin("ATOMIC_SHORT_LOCK_FREE", "1");
        pp.define_builtin("ATOMIC_INT_LOCK_FREE", "1");
        pp.define_builtin("ATOMIC_LONG_LOCK_FREE", "1");
        pp.define_builtin("ATOMIC_LLONG_LOCK_FREE", "1");
        pp.define_builtin("ATOMIC_POINTER_LOCK_FREE", "1");
    } // !freestanding: C11 <stdatomic.h> 宏仅 hosted 模式预置
      // 内存序别名 (memory_order_xxx 已在上面定义)
      // __attribute__: 不定义为宏, 让 token 透传到解析器处理
      // 解析器会识别 __attribute__ 并处理 vector_size 等属性
      // __has_attribute / __has_builtin / __has_feature: 不在宏表中定义, 在展开时特殊处理
      // 这样可以在宏展开路径和 #if 路径都返回正确值
      // GCC 接受 `__attribute` (无尾部双下划线) 作为 `__attribute__` 的简写。
      // kernel 7.1 的 __noinstr_section() 误用此写法, 故加入映射.
    pp.macros.insert(
        "__attribute".to_string(),
        MacroDef {
            params: None,
            body: "__attribute__".to_string(),
            variadic: false,
        },
    );
    // likely/unlikely 分支提示
    //
    // 曾经在这里无条件预定义 `likely(x) → (x)` / `unlikely(x) → (x)`。
    // 这不属于 ISO C 也不属于 GCC 的预定义宏：它们永远由使用方的头文件
    // 自己定义（Linux 内核 `include/linux/compiler.h`、glibc 的
    // `sys/cdefs.h` 用 `__glibc_likely`）。预定义会直接污染用户命名空间：
    // gcc.dg 的 `tree-ssa/counts-1.c` 自己写了 `void unlikely (void)`，
    // 调用点被展开成 `()`，报「expected expression, got RParen」；
    // 内核源码里同名的静态函数/宏也会踩到。删除后与 gcc 行为一致。
    // MODULE_LICENSE/AUTHOR/DESCRIPTION/ALIAS 等模块宏
    // 展开为 .modinfo section 的字符串变量
    pp.macros.insert("MODULE_LICENSE".to_string(), MacroDef {
        params: Some(vec!["x".to_string()]),
        body: "static const char __module_license[] __attribute__((section(\".modinfo\"))) = \"license=\" x;".to_string(),
        variadic: false,
    });
    pp.macros.insert("MODULE_AUTHOR".to_string(), MacroDef {
        params: Some(vec!["x".to_string()]),
        body: "static const char __module_author[] __attribute__((section(\".modinfo\"))) = \"author=\" x;".to_string(),
        variadic: false,
    });
    pp.macros.insert("MODULE_DESCRIPTION".to_string(), MacroDef {
        params: Some(vec!["x".to_string()]),
        body: "static const char __module_description[] __attribute__((section(\".modinfo\"))) = \"description=\" x;".to_string(),
        variadic: false,
    });
    pp.macros.insert("MODULE_ALIAS".to_string(), MacroDef {
        params: Some(vec!["x".to_string()]),
        body: "static const char __module_alias[] __attribute__((section(\".modinfo\"))) = \"alias=\" x;".to_string(),
        variadic: false,
    });
    pp.macros.insert("MODULE_INFO".to_string(), MacroDef {
        params: Some(vec!["tag".to_string(), "info".to_string()]),
        body: "static const char __module_info[] __attribute__((section(\".modinfo\"))) = tag \"=\" info;".to_string(),
        variadic: false,
    });
    // percpu 支持: DEFINE_PER_CPU(type, name) 展开为 .data..percpu section 的变量
    pp.macros.insert(
        "DEFINE_PER_CPU".to_string(),
        MacroDef {
            params: Some(vec!["type".to_string(), "name".to_string()]),
            body: "__attribute__((section(\".data..percpu\"))) type name".to_string(),
            variadic: false,
        },
    );
    pp.macros.insert(
        "DEFINE_PER_CPU_SHARED_ALIGNED".to_string(),
        MacroDef {
            params: Some(vec!["type".to_string(), "name".to_string()]),
            body: "__attribute__((section(\".data..percpu\"), __aligned__(64))) type name"
                .to_string(),
            variadic: false,
        },
    );
    pp.macros.insert(
        "DECLARE_PER_CPU".to_string(),
        MacroDef {
            params: Some(vec!["type".to_string(), "name".to_string()]),
            body: "extern __attribute__((section(\".data..percpu\"))) type name".to_string(),
            variadic: false,
        },
    );
    // percpu 访问宏: Linux 内核 x86_64 per-cpu 区域通过 %gs 段寄存器访问.
    // __percpu 类型限定符: 标记变量位于 per-cpu 区域
    pp.macros.insert(
        "__percpu".to_string(),
        MacroDef {
            params: None,
            body: "__attribute__((section(\".data..percpu\"))) __seg_gs".to_string(),
            variadic: false,
        },
    );
    // __get_cpu_var(var): 访问当前 CPU 的 per-cpu 变量
    // 通过 __seg_gs 指针解引用生成 %gs: 段前缀访问.
    // 展开流程: &(var) 取 per-cpu 变量地址 → 强转为 __seg_gs 指针
    // → 解引用时代码生成发射 %gs: 段前缀.
    pp.macros.insert(
        "__get_cpu_var".to_string(),
        MacroDef {
            params: Some(vec!["var".to_string()]),
            body: "(*((__typeof__(var) __seg_gs *)(&(var))))".to_string(),
            variadic: false,
        },
    );
    // per_cpu(var, cpu): 访问指定 CPU 的 per-cpu 变量
    // 通过 per_cpu_offset(cpu) 计算目标 CPU 的 per-cpu 偏移,
    // 加上变量基址后通过 __seg_gs 指针解引用访问.
    // per_cpu_offset() 由内核提供 (arch/x86/include/asm/percpu.h).
    pp.macros.insert(
        "per_cpu".to_string(),
        MacroDef {
            params: Some(vec!["var".to_string(), "cpu".to_string()]),
            body: "(*({ \
                unsigned long __pcpu_off = per_cpu_offset(cpu); \
                __typeof__(var) __seg_gs *__pcpu_ptr = \
                    (__typeof__(var) __seg_gs *)((unsigned long)(&(var)) + __pcpu_off); \
                __pcpu_ptr; \
            }))"
            .to_string(),
            variadic: false,
        },
    );
    // __this_cpu_read(var): 读取当前 CPU 的 per-cpu 变量
    // 使用内联汇编确保正确的段前缀访问
    pp.macros.insert(
        "__this_cpu_read".to_string(),
        MacroDef {
            params: Some(vec!["var".to_string()]),
            body: "({ __typeof__(var) __val; asm volatile(\"mov %%gs:%1, %0\" : \"=r\"(__val) : \"m\"(var)); __val; })".to_string(),
            variadic: false,
        },
    );
    // __this_cpu_write(var, val): 写入当前 CPU 的 per-cpu 变量
    pp.macros.insert(
        "__this_cpu_write".to_string(),
        MacroDef {
            params: Some(vec!["var".to_string(), "val".to_string()]),
            body:
                "({ asm volatile(\"mov %0, %%gs:%1\" : : \"r\"(val), \"m\"(var) : \"memory\"); })"
                    .to_string(),
            variadic: false,
        },
    );
    // this_cpu_read(var): 带屏障的读取
    pp.macros.insert(
        "this_cpu_read".to_string(),
        MacroDef {
            params: Some(vec!["var".to_string()]),
            body: "({ __typeof__(var) __val; asm volatile(\"mov %%gs:%1, %0\" : \"=r\"(__val) : \"m\"(var)); __val; })".to_string(),
            variadic: false,
        },
    );
    // this_cpu_write(var, val): 带屏障的写入
    pp.macros.insert(
        "this_cpu_write".to_string(),
        MacroDef {
            params: Some(vec!["var".to_string(), "val".to_string()]),
            body:
                "({ asm volatile(\"mov %0, %%gs:%1\" : : \"r\"(val), \"m\"(var) : \"memory\"); })"
                    .to_string(),
            variadic: false,
        },
    );
    // __this_cpu_add(var, val): 原子加操作
    pp.macros.insert(
        "__this_cpu_add".to_string(),
        MacroDef {
            params: Some(vec!["var".to_string(), "val".to_string()]),
            body:
                "({ asm volatile(\"add %0, %%gs:%1\" : : \"r\"(val), \"m\"(var) : \"memory\"); })"
                    .to_string(),
            variadic: false,
        },
    );
    // __this_cpu_inc(var): 原子自增
    pp.macros.insert(
        "__this_cpu_inc".to_string(),
        MacroDef {
            params: Some(vec!["var".to_string()]),
            body: "({ asm volatile(\"incl %%gs:%0\" : : \"m\"(var) : \"memory\"); })".to_string(),
            variadic: false,
        },
    );
    // __this_cpu_dec(var): 原子自减
    pp.macros.insert(
        "__this_cpu_dec".to_string(),
        MacroDef {
            params: Some(vec!["var".to_string()]),
            body: "({ asm volatile(\"decl %%gs:%0\" : : \"m\"(var) : \"memory\"); })".to_string(),
            variadic: false,
        },
    );
    // C99 <inttypes.h> format macros
    // PRIdN / PRIuN / PRIxN: printf format specifiers for fixed-width types
    // These depend on the data model (LP64 vs ILP32)
    pp.define_builtin("__PRId8", "\"d\"");
    pp.define_builtin("__PRIi8", "\"i\"");
    pp.define_builtin("__PRIo8", "\"o\"");
    pp.define_builtin("__PRIu8", "\"u\"");
    pp.define_builtin("__PRIx8", "\"x\"");
    pp.define_builtin("__PRIX8", "\"X\"");
    pp.define_builtin("__PRId16", "\"d\"");
    pp.define_builtin("__PRIi16", "\"i\"");
    pp.define_builtin("__PRIo16", "\"o\"");
    pp.define_builtin("__PRIu16", "\"u\"");
    pp.define_builtin("__PRIx16", "\"x\"");
    pp.define_builtin("__PRIX16", "\"X\"");
    pp.define_builtin("__PRId32", "\"d\"");
    pp.define_builtin("__PRIi32", "\"i\"");
    pp.define_builtin("__PRIo32", "\"o\"");
    pp.define_builtin("__PRIu32", "\"u\"");
    pp.define_builtin("__PRIx32", "\"x\"");
    pp.define_builtin("__PRIX32", "\"X\"");
    if is_lp64 {
        // LP64: int64_t = long int
        pp.define_builtin("__PRId64", "\"ld\"");
        pp.define_builtin("__PRIi64", "\"li\"");
        pp.define_builtin("__PRIo64", "\"lo\"");
        pp.define_builtin("__PRIu64", "\"lu\"");
        pp.define_builtin("__PRIx64", "\"lx\"");
        pp.define_builtin("__PRIX64", "\"lX\"");
    } else {
        // ILP32: int64_t = long long int
        pp.define_builtin("__PRId64", "\"lld\"");
        pp.define_builtin("__PRIi64", "\"lli\"");
        pp.define_builtin("__PRIo64", "\"llo\"");
        pp.define_builtin("__PRIu64", "\"llu\"");
        pp.define_builtin("__PRIx64", "\"llx\"");
        pp.define_builtin("__PRIX64", "\"llX\"");
    }
    // inttypes.h PRIdMAX / PRIdPTR etc.
    if is_lp64 {
        pp.define_builtin("__PRIdMAX", "\"ld\"");
        pp.define_builtin("__PRIuMAX", "\"lu\"");
        pp.define_builtin("__PRIxMAX", "\"lx\"");
        pp.define_builtin("__PRIdPTR", "\"ld\"");
        pp.define_builtin("__PRIuPTR", "\"lu\"");
        pp.define_builtin("__PRIxPTR", "\"lx\"");
    } else {
        pp.define_builtin("__PRIdMAX", "\"lld\"");
        pp.define_builtin("__PRIuMAX", "\"llu\"");
        pp.define_builtin("__PRIxMAX", "\"llx\"");
        pp.define_builtin("__PRIdPTR", "\"d\"");
        pp.define_builtin("__PRIuPTR", "\"u\"");
        pp.define_builtin("__PRIxPTR", "\"x\"");
    }
    // SCNdN / SCNuN: scanf format specifiers (same as printf for standard types)
    pp.define_builtin("__SCNd8", "\"hhd\"");
    pp.define_builtin("__SCNu8", "\"hhu\"");
    pp.define_builtin("__SCNd16", "\"hd\"");
    pp.define_builtin("__SCNu16", "\"hu\"");
    pp.define_builtin("__SCNd32", "\"d\"");
    pp.define_builtin("__SCNu32", "\"u\"");
    if is_lp64 {
        pp.define_builtin("__SCNd64", "\"ld\"");
        pp.define_builtin("__SCNu64", "\"lu\"");
    } else {
        pp.define_builtin("__SCNd64", "\"lld\"");
        pp.define_builtin("__SCNu64", "\"llu\"");
    }
    // C99 <float.h> macros
    pp.define_builtin("__FLT_RADIX__", "2");
    pp.define_builtin("__FLT_MANT_DIG__", "24");
    pp.define_builtin("__FLT_DIG__", "6");
    pp.define_builtin("__FLT_MIN_EXP__", "(-125)");
    pp.define_builtin("__FLT_MIN_10_EXP__", "(-37)");
    pp.define_builtin("__FLT_MAX_EXP__", "128");
    pp.define_builtin("__FLT_MAX_10_EXP__", "38");
    pp.define_builtin("__FLT_MAX__", "3.40282347e+38F");
    pp.define_builtin("__FLT_MIN__", "1.17549435e-38F");
    pp.define_builtin("__FLT_EPSILON__", "1.19209290e-7F");
    pp.define_builtin("__FLT_HAS_DENORM__", "1");
    pp.define_builtin("__DBL_MANT_DIG__", "53");
    pp.define_builtin("__DBL_DIG__", "15");
    pp.define_builtin("__DBL_MIN_EXP__", "(-1021)");
    pp.define_builtin("__DBL_MIN_10_EXP__", "(-307)");
    pp.define_builtin("__DBL_MAX_EXP__", "1024");
    pp.define_builtin("__DBL_MAX_10_EXP__", "308");
    pp.define_builtin("__DBL_MAX__", "1.7976931348623157e+308");
    pp.define_builtin("__DBL_MIN__", "2.2250738585072014e-308");
    pp.define_builtin("__DBL_EPSILON__", "2.2204460492503131e-16");
    pp.define_builtin("__DBL_HAS_DENORM__", "1");
    pp.define_builtin("__LDBL_MANT_DIG__", "64");
    pp.define_builtin("__LDBL_DIG__", "18");
    pp.define_builtin("__LDBL_MIN_EXP__", "(-16381)");
    pp.define_builtin("__LDBL_MIN_10_EXP__", "(-4931)");
    pp.define_builtin("__LDBL_MAX_EXP__", "16384");
    pp.define_builtin("__LDBL_MAX_10_EXP__", "4932");
    pp.define_builtin("__LDBL_MAX__", "1.18973149535723176502e+4932L");
    pp.define_builtin("__LDBL_MIN__", "3.36210314311209350626e-4932L");
    pp.define_builtin("__LDBL_EPSILON__", "1.08420217248550443401e-19L");
    pp.define_builtin("__LDBL_HAS_DENORM__", "1");
    // ISO/IEC TS 18661-3 <float.h> macros for _FloatN / _FloatNx
    // 宿主 GCC 的 <float.h> 在 `__STDC_WANT_IEC_60559_TYPES_EXT__` 下用
    // `#ifdef __FLT<W>_MANT_DIG__` 门控生成 FLT<W>_* 公开宏; 一个都不预定义时
    // 那些宏全部缺失, gcc-dg torture/float32-floath.c 等直接 `#error`
    // "FLT32_MANT_DIG undefined"。
    // 取值描述 **dcc 实际实现的类型**: parse_type_mode 把 _FloatN 退化成基础
    // 浮点 (f16/f32→float, f32x/f64→double, f64x/f128/f128x→long double),
    // 所以宏必须与退化后的位宽一致, 否则 floatn-floath.h 的运行时比较会错。
    // 后缀 fN/fNx 字面量已由 strip_float_suffix 支持。
    // _Float16 / _Float32: binary32 (与 float 同)
    pp.define_builtin("__FLT16_MANT_DIG__", "24");
    pp.define_builtin("__FLT16_DIG__", "6");
    pp.define_builtin("__FLT16_MIN_EXP__", "(-125)");
    pp.define_builtin("__FLT16_MIN_10_EXP__", "(-37)");
    pp.define_builtin("__FLT16_MAX_EXP__", "128");
    pp.define_builtin("__FLT16_MAX_10_EXP__", "38");
    pp.define_builtin("__FLT16_MAX__", "3.40282347e+38F");
    pp.define_builtin("__FLT16_MIN__", "1.17549435e-38F");
    pp.define_builtin("__FLT16_EPSILON__", "1.19209290e-7F");
    pp.define_builtin("__FLT16_DECIMAL_DIG__", "9");
    pp.define_builtin("__FLT16_DENORM_MIN__", "1.40129846e-45F");
    pp.define_builtin("__FLT32_MANT_DIG__", "24");
    pp.define_builtin("__FLT32_DIG__", "6");
    pp.define_builtin("__FLT32_MIN_EXP__", "(-125)");
    pp.define_builtin("__FLT32_MIN_10_EXP__", "(-37)");
    pp.define_builtin("__FLT32_MAX_EXP__", "128");
    pp.define_builtin("__FLT32_MAX_10_EXP__", "38");
    pp.define_builtin("__FLT32_MAX__", "3.40282347e+38F");
    pp.define_builtin("__FLT32_MIN__", "1.17549435e-38F");
    pp.define_builtin("__FLT32_EPSILON__", "1.19209290e-7F");
    pp.define_builtin("__FLT32_DECIMAL_DIG__", "9");
    pp.define_builtin("__FLT32_DENORM_MIN__", "1.40129846e-45F");
    // _Float32x / _Float64: binary64 (与 double 同)
    pp.define_builtin("__FLT32X_MANT_DIG__", "53");
    pp.define_builtin("__FLT32X_DIG__", "15");
    pp.define_builtin("__FLT32X_MIN_EXP__", "(-1021)");
    pp.define_builtin("__FLT32X_MIN_10_EXP__", "(-307)");
    pp.define_builtin("__FLT32X_MAX_EXP__", "1024");
    pp.define_builtin("__FLT32X_MAX_10_EXP__", "308");
    pp.define_builtin("__FLT32X_MAX__", "1.7976931348623157e+308");
    pp.define_builtin("__FLT32X_MIN__", "2.2250738585072014e-308");
    pp.define_builtin("__FLT32X_EPSILON__", "2.2204460492503131e-16");
    pp.define_builtin("__FLT32X_DECIMAL_DIG__", "17");
    pp.define_builtin("__FLT32X_DENORM_MIN__", "4.9406564584124654e-324");
    pp.define_builtin("__FLT64_MANT_DIG__", "53");
    pp.define_builtin("__FLT64_DIG__", "15");
    pp.define_builtin("__FLT64_MIN_EXP__", "(-1021)");
    pp.define_builtin("__FLT64_MIN_10_EXP__", "(-307)");
    pp.define_builtin("__FLT64_MAX_EXP__", "1024");
    pp.define_builtin("__FLT64_MAX_10_EXP__", "308");
    pp.define_builtin("__FLT64_MAX__", "1.7976931348623157e+308");
    pp.define_builtin("__FLT64_MIN__", "2.2250738585072014e-308");
    pp.define_builtin("__FLT64_EPSILON__", "2.2204460492503131e-16");
    pp.define_builtin("__FLT64_DECIMAL_DIG__", "17");
    pp.define_builtin("__FLT64_DENORM_MIN__", "4.9406564584124654e-324");
    // _Float64x / _Float128 / _Float128x: x87 80-bit (与 long double 同)
    pp.define_builtin("__FLT64X_MANT_DIG__", "64");
    pp.define_builtin("__FLT64X_DIG__", "18");
    pp.define_builtin("__FLT64X_MIN_EXP__", "(-16381)");
    pp.define_builtin("__FLT64X_MIN_10_EXP__", "(-4931)");
    pp.define_builtin("__FLT64X_MAX_EXP__", "16384");
    pp.define_builtin("__FLT64X_MAX_10_EXP__", "4932");
    pp.define_builtin("__FLT64X_MAX__", "1.18973149535723176502e+4932L");
    pp.define_builtin("__FLT64X_MIN__", "3.36210314311209350626e-4932L");
    pp.define_builtin("__FLT64X_EPSILON__", "1.08420217248550443401e-19L");
    pp.define_builtin("__FLT64X_DECIMAL_DIG__", "21");
    pp.define_builtin("__FLT64X_DENORM_MIN__", "3.64519953188248529979e-4951L");
    // __float128 / _Float128 = IEEE binary128 (113 位尾数, 15 位指数,
    // 偏置 16383)。这些值**必须**是 binary128 自己的极值，不能沿用
    // long double (binary80) 的那一套 —— 沿用会让 FLT128_TRUE_MIN 取到
    // binary80 的次正规数，转成 binary128 后既不是 binary128 的真最小值，
    // 也不满足 isnormal()==0 之类的判据。
    // 一律用十六进制字面量 + F128 后缀：十进制字面量要经 f64 中转，
    // 1e-4932 这类会直接下溢成 0。
    pp.define_builtin("__FLT128_MANT_DIG__", "113");
    pp.define_builtin("__FLT128_DIG__", "33");
    pp.define_builtin("__FLT128_MIN_EXP__", "(-16381)");
    pp.define_builtin("__FLT128_MIN_10_EXP__", "(-4931)");
    pp.define_builtin("__FLT128_MAX_EXP__", "16384");
    pp.define_builtin("__FLT128_MAX_10_EXP__", "4932");
    pp.define_builtin("__FLT128_MAX__", "0x1.ffffffffffffffffffffffffffffp+16383F128");
    pp.define_builtin("__FLT128_MIN__", "0x1p-16382F128");
    pp.define_builtin("__FLT128_EPSILON__", "0x1p-112F128");
    pp.define_builtin("__FLT128_DECIMAL_DIG__", "36");
    pp.define_builtin("__FLT128_DENORM_MIN__", "0x1p-16494F128");
    // 注意：这里**不**定义 __FLT128X_*。宿主 gcc 在 x86_64 上明确拒绝
    // `_Float128x`（binary128 之外没有可用的第二种 128 位格式），因此
    // `gcc -dM -E` 里也没有这组宏。dcc 先前定义了它们，等于向 <float.h>
    // 谎称支持 _Float128x：floatn-convert.c 等处 `#ifdef FLT128X_MAX`
    // 判定为「支持」，随后使用 _Float128x 类型又撞上 E1192。删掉后与
    // 宿主一致，测试按自己的 `#ifndef` 回退到 _Float32。
    pp.define_builtin("__DECIMAL_DIG__", "21");
    // C99 <limits.h> completeness
    // CHAR_BIT already defined as __CHAR_BIT__
    pp.define_builtin("__MB_LEN_MAX__", "16");
    // SCHAR_MIN/SCHAR_MAX already via __INT8_MIN__/__INT8_MAX__
    // UCHAR_MAX already via __UINT8_MAX__
    // SHRT_MIN/SHRT_MAX already via __INT16_MIN__/__INT16_MAX__
    // USHRT_MAX already via __UINT16_MAX__
    // INT_MIN/INT_MAX already via __INT32_MIN__/__INT32_MAX__
    // UINT_MAX already via __UINT32_MAX__
    // LONG_MIN/LONG_MAX/LONG_ULONG_MAX depend on data model
    // __LONG_MIN__ 由 __LONG_MAX__ 导出, LP64/ILP32 下都成立
    pp.define_builtin("__LONG_MIN__", "(-__LONG_MAX__ - 1L)");
    // LLONG_MIN/LLONG_MAX
    pp.define_builtin("__LLONG_MIN__", "(-__LONG_LONG_MAX__ - 1LL)");
    pp.define_builtin("__ULLONG_MAX__", "18446744073709551615ULL");
    // C99 <tgmath.h> support
    // Type-generic math functions use _Generic (C11) to dispatch
    // to the correct float/double/long double variant.
    // These are defined with __tg_ prefix to avoid interfering
    // with function declarations. A <tgmath.h> header would map
    // the standard names to these prefixed macros.
    let tgmath_fns = [
        "acos",
        "asin",
        "atan",
        "acosh",
        "asinh",
        "atanh",
        "cos",
        "sin",
        "tan",
        "cosh",
        "sinh",
        "tanh",
        "exp",
        "log",
        "log10",
        "log2",
        "exp2",
        "expm1",
        "log1p",
        "sqrt",
        "cbrt",
        "hypot",
        "fabs",
        "ceil",
        "floor",
        "round",
        "trunc",
        "rint",
        "nearbyint",
        "fmod",
        "remainder",
        "remquo",
        "copysign",
        "nextafter",
        "nexttoward",
        "fdim",
        "fmax",
        "fmin",
        "fma",
        "erf",
        "erfc",
        "lgamma",
        "tgamma",
    ];
    for fn_name in &tgmath_fns {
        // _Generic based type-generic dispatch
        // For 1-arg functions: _Generic(x, float: fn##f, default: fn, long double: fn##l)
        let macro_body = format!(
            "_Generic((x), float: {fn}f, default: {fn}, long double: {fn}l)(x)",
            fn = fn_name
        );
        pp.macros.insert(
            format!("__tg_{}", fn_name),
            MacroDef {
                params: Some(vec!["x".to_string()]),
                body: macro_body,
                variadic: false,
            },
        );
    }
    // 2-argument tgmath functions
    let tgmath_fns2 = [
        "atan2",
        "pow",
        "hypot",
        "fmod",
        "remainder",
        "copysign",
        "nextafter",
        "fdim",
        "fmax",
        "fmin",
    ];
    for fn_name in &tgmath_fns2 {
        let macro_body = format!(
            "_Generic((x)+(y), float: {fn}f, default: {fn}, long double: {fn}l)(x,y)",
            fn = fn_name
        );
        pp.macros.insert(
            format!("__tg_{}", fn_name),
            MacroDef {
                params: Some(vec!["x".to_string(), "y".to_string()]),
                body: macro_body,
                variadic: false,
            },
        );
    }
    // C99 freestanding <errno.h>
    pp.define_builtin("__errno", "(*__errno_location())");
    pp.define_builtin("EDOM", "33");
    pp.define_builtin("ERANGE", "34");
    pp.define_builtin("EILSEQ", "84");
    // C99 freestanding <setjmp.h>
    // jmp_buf size: x86_64 = 200 bytes (glibc), simplified to 64 for nolibc
    pp.define_builtin("__JB_SIZE__", "200");
    // C99 freestanding <signal.h>
    pp.define_builtin("__SIG_DFL", "0");
    pp.define_builtin("__SIG_IGN", "1");
    pp.define_builtin("__SIG_ERR", "-1");
    pp.define_builtin("__SIGHUP", "1");
    pp.define_builtin("__SIGINT", "2");
    pp.define_builtin("__SIGQUIT", "3");
    pp.define_builtin("__SIGILL", "4");
    pp.define_builtin("__SIGTRAP", "5");
    pp.define_builtin("__SIGABRT", "6");
    pp.define_builtin("__SIGBUS", "7");
    pp.define_builtin("__SIGFPE", "8");
    pp.define_builtin("__SIGKILL", "9");
    pp.define_builtin("__SIGSEGV", "11");
    pp.define_builtin("__SIGPIPE", "13");
    pp.define_builtin("__SIGALRM", "14");
    pp.define_builtin("__SIGTERM", "15");
    // User -D definitions must follow all builtin macros. `-undef` keeps
    // only the standard-reserved macros, as GCC does.
    if undef_builtins {
        pp.macros
            .retain(|name, _| name == "__STDC__" || name.starts_with("__STDC_"));
        pp.macro_digest.set(None);
    }
    for (name, val) in defines {
        if val.as_deref() == Some(DCC_UNDEF_SENTINEL) {
            pp.remove_macro(name);
            continue;
        }
        let v = val.as_deref().unwrap_or("1");
        pp.define_builtin(name, v);
    }

    // 处理 -include 强制包含文件
    for fi in force_includes {
        pp.force_include(fi);
    }

    // PCH 加载: 在 -include / 用户 -D 之后, TU 主源之前注入。
    // PCH 是加速路径: 读取失败、格式损坏或 hash 不匹配都只发 warning,
    // 然后按普通无 PCH 路径继续预处理当前 TU。
    {
        let mut try_load_pch = |pch_path: &str| {
            match fs::read_to_string(pch_path) {
                Ok(content) => match PchBundle::deserialize(&content) {
                    Ok(bundle) => {
                        // 完整性: TU 侧当前宏表 hash (进入 TU 主源前的快照) 应等于
                        // PCH 创建时进入源前的快照. 这是 dcc 简化等价于 GCC 的
                        // PCH timestamp + checksum: 不一致时回退到无 PCH, 强制
                        // 完整重处理.
                        let cur_macro_hash = pp.hash_macro_state();
                        if cur_macro_hash == bundle.macro_hash {
                            bundle.apply(&mut pp);
                        } else {
                            pp.diags.push(Diagnostic::warn(
                                "W0400",
                                format!(
                                    "PCH {} is incompatible with current macro state \
                                    (saved hash {:x}, current {:x}); falling back without PCH",
                                    pch_path, bundle.macro_hash, cur_macro_hash
                                ),
                                Span::point(file, 1, 1),
                            ));
                        }
                    },
                    Err(e) => {
                        pp.diags.push(Diagnostic::warn(
                            "W0401",
                            format!(
                                "failed to load PCH {}: {}; falling back without PCH",
                                pch_path, e
                            ),
                            Span::point(file, 1, 1),
                        ));
                    },
                },
                Err(e) => {
                    pp.diags.push(Diagnostic::warn(
                        "W0401",
                        format!(
                            "cannot read PCH file {}: {}; falling back without PCH",
                            pch_path, e
                        ),
                        Span::point(file, 1, 1),
                    ));
                },
            }
        };

        if let Some(ref pch_path) = pch_opts.include {
            try_load_pch(pch_path);
        }
        if let Some(ref pch_path) = pch_opts.include_only {
            try_load_pch(pch_path);
        }
    }

    // PCH 创建: 在主源处理之前快照宏表, 作为加载时的完整性验证基线。
    // 这避免了"创建后宏表变重"导致的 hash 漂移: 加载时只需与初始状态
    // 匹配即可 (创建时的源处理可能增加宏, 不影响加载验证).
    let create_time_macro_hash = pp.hash_macro_state();

    pp.process_text(&text, file);
    let text_output = pp.out.clone();
    let pch_deps: Vec<String> = pp.deps.clone();
    let pch_pack_history: Vec<(u32, Option<usize>)> = pp.pack_history.clone();
    let pch_weak_symbols: std::collections::HashSet<String> = pp.weak_symbols.clone();
    let pch_charset = pp.charset.clone();

    // PCH 创建: 在主源处理成功后, 把当前状态快照写入磁盘。
    // 写文件不记入 errors (即使失败, 也不让 TU 失败: 这是优化而非必需).
    if let Some(ref pch_path) = pch_opts.create {
        let has_error = pp
            .diags
            .iter()
            .any(|d| matches!(d.sev, crate::diagnostics::Severity::Error));
        if !has_error {
            let bundle = PchBundle {
                source: file.to_string(),
                charset: pp.charset.clone(),
                content_hash: create_time_macro_hash,
                macro_hash: create_time_macro_hash,
                output: pp.out.clone(),
                macros: pp
                    .macros
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
            };
            if let Err(e) = fs::write(pch_path, bundle.serialize()) {
                pp.diags.push(Diagnostic::warn(
                    "W0402",
                    format!("failed to write PCH {}: {}", pch_path, e),
                    Span::point(file, 1, 1),
                ));
            }
        } else {
            pp.diags.push(Diagnostic::warn(
                "W0403",
                format!("PCH {} not created due to preprocessing errors", pch_path),
                Span::point(file, 1, 1),
            ));
        }
    }

    PreprocessOutput {
        text: text_output,
        diags: pp.diags.clone(),
        deps: pch_deps,
        pack_history: pch_pack_history,
        weak_symbols: pch_weak_symbols,
        charset: pch_charset,
        macros: pp
            .macros
            .iter()
            .map(|(k, v)| (k.clone(), v.params.clone(), v.variadic, v.body.clone()))
            .collect(),
        line_map: pp.line_map.clone(),
        openmp_pragmas: pp.openmp_pragmas.clone(),
        fenv_access: pp.fenv_access,
        fp_contract: pp.fp_contract,
        cx_limited_range: pp.cx_limited_range,
        visibility_history: pp.visibility_history.clone(),
        include_count: pp.include_count,
        macro_expand_count: pp.macro_expand_count,
    }
}

/// 探测 GCC 内建头文件目录（`stddef.h`/`stdarg.h` 那一族所在处）。
///
/// **不再起 `gcc -print-file-name=include`**：那是 dcc 在编译阶段唯一会拉起
/// gcc 进程的地方，全链「不起 gcc」的验收口径下它就是一个缺口；更实际的是，
/// 构建里把 `gcc` 摆成陷阱时这条探针会静默失败，于是 dcc 丢掉内建头路径、
/// 报 `include file not found: stddef.h`（假失败）。改为直接扫产物目录：
/// `/usr/lib/gcc/<target>/<version>/include`，版本目录降序（与 gcc 驱动
/// 默认选最新工具链同口径）。`DCC_GCC_INCLUDE_DIR` 可显式覆盖。
pub(crate) fn host_gcc_include_dirs() -> &'static [PathBuf] {
    static DIRS: OnceLock<Vec<PathBuf>> = OnceLock::new();
    DIRS.get_or_init(|| {
        let mut dirs = Vec::new();
        if let Some(d) = std::env::var_os("DCC_GCC_INCLUDE_DIR") {
            let p = PathBuf::from(d);
            if p.is_dir() {
                dirs.push(p);
            }
        }
        // base/<target>/<version>/include 三层扫描。版本目录降序，保证
        // `include` 里的 `stddef.h` 来自最新工具链（与 gcc 默认行为一致）。
        for base in ["/usr/lib/gcc", "/usr/lib64/gcc", "/usr/local/lib/gcc"] {
            let Ok(targets) = fs::read_dir(base) else {
                continue;
            };
            let mut target_dirs: Vec<PathBuf> = targets
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            target_dirs.sort();
            for target in &target_dirs {
                let Ok(versions) = fs::read_dir(target) else {
                    continue;
                };
                let mut version_dirs: Vec<PathBuf> = versions
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .collect();
                version_dirs.sort();
                for v in version_dirs.iter().rev() {
                    let inc = v.join("include");
                    if inc.is_dir() {
                        dirs.push(inc);
                    }
                }
            }
        }
        dirs
    })
}

thread_local! {
    static EXPAND_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// `#if` 表达式求值用的整型值。
///
/// C11 6.10.1p4：条件表达式里的有符号整型一律按 `intmax_t`、无符号按
/// `uintmax_t` 行事。本机两者都是 64 位，所以「64 位位模式 + 一个 unsigned
/// 标志」就足以表达全部语义；`int`/`long`/`long long` 的宽度差异在这一层
/// 不再出现，只影响字面量的**符号性**（见 `parse_number`）。
///
/// 为什么不能继续用 `i64`：`ULONG_MAX` 展开成 `0xffffffffffffffff`，
/// 旧实现 `i64::from_str_radix(...).unwrap_or(0)` 解析溢出后静默变成 **0**，
/// 于是 `#if ((ULONG_MAX >> 31) >> 31) >= 3` 判假，`lmathlib.c` 落到
/// `Rand64 = unsigned long long` 分支；同时 `#if 0xffffffffffffffffu > 0`
/// 也判假。x86-64 上两条分支恰好等宽，所以只有 `math.random` 的序列对不上。
#[derive(Clone, Copy, PartialEq, Eq)]
struct PPInt {
    /// 位模式。无符号时按 `u64` 解释，有符号时按 `i64` 补码解释。
    v: u64,
    /// 是否无符号。混合运算时任一侧为真则按无符号进行。
    uns: bool,
}

impl PPInt {
    const fn signed(v: i64) -> Self {
        Self {
            v: v as u64,
            uns: false,
        }
    }

    fn unsigned(v: u64) -> Self {
        Self { v, uns: true }
    }

    /// 与 C 的「通常算术转换」一致：任一侧无符号就都按无符号处理。
    fn promote(self, other: Self) -> (u64, u64, bool) {
        (self.v, other.v, self.uns || other.uns)
    }

    fn truthy(self) -> Self {
        Self::signed((self.v != 0) as i64)
    }

    fn to_i64(self) -> i64 {
        self.v as i64
    }
}
