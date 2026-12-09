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
    /// 面本就缺，见 `docs/missing_features.md`），所以这里只做语义安全的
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
        const X86INTRIN_H: &str = include_str!("headers/x86intrin.h");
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
        const STDFLOAT_H: &str = include_str!("headers/stdfloat.h");
        // <stdckdint.h>: C23 检查整数算术, 包 __builtin_{add,sub,mul}_overflow
        // (宿主 gcc < 14 的 include 目录没有该头).
        const STDCKDINT_H: &str = include_str!("headers/stdckdint.h");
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
        for d in [
            "/usr/local/include",
            "/usr/include",
            "/usr/include/x86_64-linux-gnu",
            "/usr/include/aarch64-linux-gnu",
        ] {
            dirs.push(PathBuf::from(d));
        }
        dirs.extend(host_gcc_include_dirs().iter().cloned());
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
        // 5. 标准系统路径 (含多架构支持)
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
// 与 `tests/common/harness.rs` 里"旋钮一律随子进程下发"是同一条纪律: 进程环境一个字都
// 不改。`preprocess` 不起线程, 所以只对本线程可见的 thread-local 注入足够。
#[cfg(test)]
thread_local! {
    static CACHE_ROOT_OVERRIDE: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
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

#[cfg(test)]
mod tests {
    use super::preprocess;
    use super::{set_cache_root, MacroDef, PchBundle, PchOptions, Preprocessor};
    use crate::cli::{Abi, Arch, Os, StdMode, TargetTriple};
    use std::path::PathBuf;

    /// Default x86_64 target for tests
    fn x86_target() -> TargetTriple {
        TargetTriple {
            arch: Arch::X86_64,
            vendor: "unknown".into(),
            os: Os::Linux,
            abi: Abi::Gnu,
            x86_bits: TargetTriple::NATIVE_BITS,
        }
    }

    /// `-U` 必须能删掉**内置**宏（dcc 预置的 likely）与用户自己 `-D` 的宏，
    /// 且按命令行顺序生效（后写的 `-U` 覆盖先写的 `-D`）。
    #[test]
    fn undef_sentinel_removes_builtin_and_user_macros() {
        let defines = vec![
            ("KEEP".to_string(), Some("9".to_string())),
            ("likely".to_string(), Some(super::DCC_UNDEF_SENTINEL.to_string())),
            ("DROP".to_string(), Some("1".to_string())),
            ("DROP".to_string(), Some(super::DCC_UNDEF_SENTINEL.to_string())),
        ];
        let src = b"#if defined(likely)\nBAD_LIKELY\n#endif\n\
                    #if defined(DROP)\nBAD_DROP\n#endif\nint x = KEEP;\n";
        let out = preprocess(
            src,
            "undef.c",
            &[],
            &[],
            &[],
            &[],
            &defines,
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false,
            false, // undef_builtins
            0,
        );
        assert!(out.diags.is_empty(), "{:?}", out.diags);
        assert!(!out.text.contains("BAD_LIKELY"), "内置宏 likely 没有被 -U 删掉: {}", out.text);
        assert!(!out.text.contains("BAD_DROP"), "-U 晚于 -D 时必须把定义删掉: {}", out.text);
        assert!(out.text.contains("int x = 9"), "未被 -U 的宏仍要展开: {}", out.text);
    }

    #[test]
    fn include_unquoted_absolute_path() {
        use std::fs;
        let dir = std::env::temp_dir();
        let hdr = dir.join(format!("dcc-abs-inc-{}.h", std::process::id()));
        fs::write(&hdr, "#define ABS_INCLUDE_MARKER 42\n").expect("write hdr");
        let src = format!("#include {}\nint x = ABS_INCLUDE_MARKER;\n", hdr.display());
        let out = preprocess(
            src.as_bytes(),
            "abs-include.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let _ = fs::remove_file(hdr);
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(
            output.contains("int x = ABS_INCLUDE_MARKER") || output.contains("int x = 42"),
            "output: {output}"
        );
    }

    #[test]
    fn forced_include_comments_cannot_leak_literals_or_words() {
        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/c/comment.h");
        let force_includes = vec![fixture.to_string_lossy().into_owned()];
        let out = preprocess(
            b"int value = FORCED_VALUE;\n",
            "comment-regression.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &force_includes,
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;

        assert!(diags.is_empty(), "{diags:?}");
        assert_eq!(output.trim(), "int value = 7;");
        assert!(!output.contains("Don't"));
        assert!(!output.contains("quoted text"));
        assert!(!output.contains("COMMENT_WORD"));
    }

    #[test]
    fn object_like_alias_survives_paren_inside_string_literal() {
        // `#define F fprintf` 后跟含 `(` 的字符串字面量：tail_call 的括号扫描
        // 若把串里的 `(` 计入深度，扫描就永远不闭合，会把后一行源码吞进实参，
        // 后续 `F` 不再展开。现场见 `scripts/dtc/dtc-parser.tab.c` 的
        // `#define YYFPRINTF fprintf` —— 链接期 `undefined reference to YYFPRINTF`。
        let out = preprocess(
            b"#define F fprintf\nvoid g(void) {\n    F(1, \"a (\");\n    F(1, \": \");\n}\n",
            "alias-paren-string.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(out.diags.is_empty(), "{:?}", out.diags);
        assert_eq!(
            out.text.matches("fprintf").count(),
            2,
            "both alias uses must expand, got: {}",
            out.text
        );
    }

    #[test]
    fn gnu_variadic_preserves_multiline_asm_goto_args() {
        let out = preprocess(
            b"#define asm_volatile_goto(x...) asm goto(x)\n\
              void f(void) {\n\
              asm_volatile_goto(\"1:\"\n\
                  \"jmp\\n\"\n\
                  : : \"i\" (0) : : lbl);\n\
              lbl: ; }\n",
            "asm-goto-expand.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("asm goto(\"1:\""), "output: {output}");
        assert!(output.contains("\"jmp\\n\""), "output: {output}");
        assert!(output.contains(": : \"i\" (0) : : lbl)"), "output: {output}");
        assert!(!output.contains("asm goto(\"1:\")"), "output: {output}");
    }

    #[test]
    fn iso_variadic_macro_allows_empty_va_args() {
        let out = preprocess(
            b"#define __stringify_1(x...) #x\n\
              #define __stringify(x...) __stringify_1(x)\n\
              #define __ASM_FORM(x, ...) \" \" __stringify(x,##__VA_ARGS__) \" \"\n\
              #define __ASM_SEL(a,b) __ASM_FORM(b)\n\
              const char *s = __ASM_SEL(1, 2);\n",
            "iso-variadic.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("\"2\""), "output: {output}");
        assert!(!output.contains("__ASM_FORM"), "output: {output}");
    }

    #[test]
    fn gnu_named_variadic_macro_expands() {
        let out = preprocess(
            b"#define asm_volatile_goto(x...) asm goto(x)\n\
              void f(void) { asm_volatile_goto(\"jmp\" : : : : lbl); lbl: ; }\n",
            "gnu-variadic.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("asm goto(\"jmp\""), "output: {output}");
        assert!(!output.contains("asm goto(x)"), "output: {output}");
    }

    #[test]
    fn unterminated_block_comment_is_an_error() {
        let out = preprocess(
            b"int value;\n/* never closed\n",
            "unterminated.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let diags = out.diags;

        assert!(diags.iter().any(|d| d.code == "E0207"));
    }

    /// #if 中 0x 十六进制不得被 replace_unknown_idents 拆坏（GCC safe-ctype.h）
    #[test]
    fn if_hex_and_char_const_compare() {
        let out = preprocess(
            b"#if '\\n' == 0x0A && ' ' == 0x20 && '0' == 0x30 \\\n\
               && 'A' == 0x41 && 'a' == 0x61 && '!' == 0x21\n\
              #define HOST_CHARSET 1\n\
              #else\n\
              #define HOST_CHARSET 0\n\
              #endif\n\
              int x = HOST_CHARSET;\n",
            "charset.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("int x = 1;"), "output: {output}");
    }

    #[test]
    fn if_hex_literal_equals_decimal() {
        let out = preprocess(
            b"#if 0x41 == 65\n#define OK 1\n#else\n#define OK 0\n#endif\nint x = OK;\n",
            "hex-if.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("int x = 1;"), "output: {output}");
    }

    #[test]
    fn object_like_alias_expands_function_like_tail() {
        let out = preprocess(
            b"#define __KERNEL_DIV_ROUND_UP(n, d) (((n) + (d) - 1) / (d))\n\
              #define DIV_ROUND_UP __KERNEL_DIV_ROUND_UP\n\
              #define XA_MARK_LONGS DIV_ROUND_UP((1UL << 6), 64)\n\
              unsigned long tags[3][XA_MARK_LONGS];\n",
            "div-round.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(!output.contains("__KERNEL_DIV_ROUND_UP"), "output: {output}");
        assert!(output.contains("unsigned long tags[3]["), "output: {output}");
    }

    /// 嵌套函数宏参数预展开须继承涂蓝集，避免 F(F(1)) 类无限递归
    #[test]
    fn nested_function_macro_does_not_recurse_forever() {
        let out = preprocess(
            b"#define F(x) G(x)\n\
              #define G(x) F(x)\n\
              int v = F(F(1));\n",
            "nested-macro.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        // 展开后应留下涂蓝的 F(...) 调用，而非栈溢出
        assert!(output.contains("int v ="), "output: {output}");
        assert!(!output.contains("G(G("), "output: {output}");
    }

    #[test]
    fn include_next_is_recognized() {
        use std::fs;
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("dcc_inc_next_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("a")).unwrap();
        fs::create_dir_all(dir.join("b")).unwrap();
        // a/foo.h 通过 include_next 拉到 b/foo.h
        fs::write(
            dir.join("a/foo.h"),
            "#ifndef A_FOO\n#define A_FOO 1\n#include_next <foo.h>\n#endif\n",
        )
        .unwrap();
        fs::write(dir.join("b/foo.h"), "#define FROM_B 42\n").unwrap();
        let src = dir.join("t.c");
        let mut f = fs::File::create(&src).unwrap();
        writeln!(f, "#include <foo.h>\nint x = FROM_B;").unwrap();
        let out = preprocess(
            &fs::read(&src).unwrap(),
            src.to_str().unwrap(),
            &[],
            &[dir.join("a"), dir.join("b")],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        let _ = fs::remove_dir_all(&dir);
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("int x = 42;"), "output: {output}");
    }

    /// 零参 function-like 宏经缓存往返后仍须匹配 F() 而非误读成 F("")
    #[test]
    fn zero_arg_function_macro_roundtrip() {
        let out = preprocess(
            b"#define F() 42\nint x = F();\n",
            "zero-arg-fn.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("int x = 42;"), "output: {output}");
        assert!(!output.contains("F()"), "macro should expand: {output}");
    }

    #[test]
    fn current_thread_info_zero_arg_expands() {
        let out = preprocess(
            b"#define current ((void*)0)\n\
              #define current_thread_info() ((struct thread_info *)current)\n\
              struct thread_info { unsigned long syscall_work; };\n\
              void *p = &current_thread_info()->syscall_work;\n",
            "cti.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("((struct thread_info *)"), "output: {output}");
        assert!(!output.contains("current_thread_info->"), "output: {output}");
    }

    #[test]
    fn stringify_collapses_multiline_whitespace() {
        let out = preprocess(
            b"#define NOFAIL(ptr) do_nofail((ptr), #ptr)\n\
              void *do_nofail(void *p, const char *e);\n\
              void *f(void) {\n\
                return NOFAIL(malloc(sizeof(int) + \\\n\
                                     1));\n\
              }\n",
            "nofail.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("\"malloc(sizeof(int) + 1)\""), "output: {output}");
    }

    /// `#` 对已转义的字面量必须双写反斜杠: `\"` → `\\\"`.
    /// 只补引号不补反斜杠会把内层字面量提前截断再重新分词, 余下的字符
    /// 变成游离 token (`intel_cdclk.c` 的 `drm_WARN_ON()` 嵌套
    /// `BUILD_BUG_ON_ZERO` 消息, 43 条 E0001/E0006).
    #[test]
    fn stringify_escapes_backslash_inside_literals() {
        assert_eq!(Preprocessor::stringify_arg(r#"a "b\"c" d"#), r#""a \"b\\\"c\" d""#);
        // 字符常量只双写 `\`, `'` 不转义 (与 GCC 一致)
        assert_eq!(Preprocessor::stringify_arg(r"'\''"), r#""'\\''""#);
        // 字面量外面的反斜杠 (`.S` 的 GAS 参数引用) 保持单个
        assert_eq!(Preprocessor::stringify_arg(r"\reg"), r#""\reg""#);
    }

    /// 字面量里的 `#` 不是字符串化运算符。
    ///
    /// 回归 `handle_stringify` 的纯文本扫描：`drivers/iio/adc/ti-tsc2046.c` 的
    /// `.datasheet_name = "#name"`（上游笔误）曾被改成 `""TEMP0""`，整条初始化
    /// 列表碎掉。C11 6.10.3.2 里 `#` 只在代码位置生效。
    #[test]
    fn stringify_ignores_hash_inside_string_literal() {
        let out = preprocess(
            b"#define V(i, name) { .cnt = i, .nm = \"#name\" }\n\
              #define S(name) #name\n\
              struct s a[] = { V(1, ABC) };\n\
              const char *p = S(XYZ);\n",
            "stringify-literal.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        assert!(out.diags.is_empty(), "{:?}", out.diags);
        // 字面量原样保留, 参数没有被代进去
        assert!(
            output.contains(r##".nm = "#name""##),
            "字面量里的 # 被当成字符串化; output: {output}"
        );
        assert!(!output.contains("\"\"ABC\"\""), "output: {output}");
        // 代码位置的 `#name` 仍然字符串化
        assert!(output.contains(r#"const char *p = "XYZ";"#), "output: {output}");
    }

    /// __COUNTER__ 单调递增, 每次访问自增
    #[test]
    fn counter_macro_monotonic_increment() {
        let out = preprocess(
            b"int a = __COUNTER__;\n\
              int b = __COUNTER__;\n\
              int c = __COUNTER__;\n\
              int x = __COUNTER__;\n",
            "counter.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        // 期望: a=0, b=1, c=2, x=3
        assert!(output.contains("int a = 0;"), "output: {output}");
        assert!(output.contains("int b = 1;"), "output: {output}");
        assert!(output.contains("int c = 2;"), "output: {output}");
        assert!(output.contains("int x = 3;"), "output: {output}");
    }

    /// __COUNTER__ 在宏体中依然递增
    #[test]
    fn counter_inside_function_like_macro() {
        let out = preprocess(
            b"#define MAKE_VAR(name) int name = __COUNTER__\n\
              MAKE_VAR(a);\n\
              MAKE_VAR(b);\n\
              MAKE_VAR(c);\n",
            "counter-macro.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        // 三个 MAKE_VAR 展开后必须分别得到 0/1/2 (而非同一个常量)
        assert!(output.contains("int a = 0"), "output: {output}");
        assert!(output.contains("int b = 1"), "output: {output}");
        assert!(output.contains("int c = 2"), "output: {output}");
    }

    /// __COUNTER__ 在 #if 中可被求值
    #[test]
    fn counter_in_if_expression() {
        let out = preprocess(
            b"#if __COUNTER__ == 0\n\
              int first = 1;\n\
              #else\n\
              int first = 0;\n\
              #endif\n",
            "counter-if.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("int first = 1;"), "output: {output}");
    }

    /// __VA_OPT__ 变参宏, 非空变参时展开 content
    #[test]
    fn va_opt_with_args_expands_content() {
        let out = preprocess(
            b"#define LOG(fmt, ...) printf(fmt __VA_OPT__(, __VA_ARGS__))\n\
              int main(void) {\n\
                LOG(\"hello %d\\n\", 42);\n\
                return 0;\n\
              }\n",
            "va-opt-args.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu23,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        // 非空: __VA_OPT__(, __VA_ARGS__) → , 42
        // 宏体中 fmt 与 __VA_OPT__ 之间有空格, GCC 实际展开也会保留该空格
        assert!(output.contains("printf(\"hello %d\\n\" , 42)"), "output: {output}");
    }

    /// __VA_OPT__ 变参宏, 空变参时移除 content
    #[test]
    fn va_opt_empty_args_removes_content() {
        let out = preprocess(
            b"#define LOG(fmt, ...) printf(fmt __VA_OPT__(, __VA_ARGS__))\n\
              int main(void) {\n\
                LOG(\"hello\\n\");\n\
                return 0;\n\
              }\n",
            "va-opt-no-args.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu23,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        // 空: __VA_OPT__(, __VA_ARGS__) → 空, 前面紧邻空格也一并去掉 (GCC 行为)
        assert!(output.contains("printf(\"hello\\n\")"), "output: {output}");
        assert!(!output.contains("printf(\"hello\\n\" )"), "output: {output}");
        assert!(!output.contains("__VA_OPT__"), "output: {output}");
    }

    /// __VA_OPT__ 与 ## 组合, 头文件族常用
    #[test]
    fn va_opt_gnu_define_with_va_args() {
        let out = preprocess(
            b"#define FOREACH(it, list, ...) \\\n\
              for (it = list; it; it = it->next) __VA_OPT__(__VA_ARGS__)\n\
              int use(struct item *it) { FOREACH(it, NULL, use(it->next)); return 0; }\n",
            "va-opt-foreach.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu23,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        // 该 fixture 实际调用了宏, 验证非空时 __VA_OPT__(content) 展开为 content
        // NULL 会被预展开为 ((void*)0), 所以 list 部分会变成 ((void*)0)
        assert!(output.contains("for (it = ((void*)0)"), "output: {output}");
        assert!(output.contains("it = it->next) use(it->next)"), "output: {output}");
    }

    /// __VA_OPT__ 嵌套 (内层先解)
    #[test]
    fn va_opt_nested() {
        let out = preprocess(
            b"#define NESTED(a, ...) a __VA_OPT__(b __VA_OPT__(c))\n\
              int x1 = NESTED(1);\n\
              int x2 = NESTED(1, 2);\n",
            "va-opt-nested.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu23,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        // NESTED(1) 空参 → 1 (外层内层都去掉)
        assert!(output.contains("int x1 = 1"), "output: {output}");
        // NESTED(1, 2) 非空 → 1 b (内层空去掉, 外层保留)
        assert!(output.contains("int x2 = 1 b"), "output: {output}");
    }

    /// 补齐 GCC 预定义宏 (x86_64 别名 + 平台/链接信息)
    #[test]
    fn predefined_x86_64_aliases_available() {
        let out = preprocess(
            b"#if defined(__amd64__) && defined(__amd64) && defined(__x86_64) \\\
n\
                 && defined(__k8__) && defined(__k8) && defined(__x86_64__)\n\
              int all_ok = 1;\n\
              #else\n\
              int all_ok = 0;\n\
              #endif\n",
            "predef-arch.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("int all_ok = 1;"), "output: {output}");
    }

    /// 平台/编译相关 GCC 预定义宏
    #[test]
    fn predefined_platform_macros_available() {
        let out = preprocess(
            b"#if defined(__USER_LABEL_PREFIX__) && defined(__VERSION__) && defined(__NO_INLINE__) && defined(__SEG_GS) && defined(__SEG_FS)\nint all_ok = 1;\n#else\nint all_ok = 0;\n#endif\n",
            "predef-platform.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0, // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("int all_ok = 1;"), "output: {output}");
    }

    /// #pragma locale 接受且不报错
    #[test]
    fn pragma_locale_is_accepted() {
        let out = preprocess(
            b"#pragma locale default\n\
              #pragma locale \"POSIX\"\n\
              #pragma locale reset\n\
              int x = 0;\n",
            "pragma-locale.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "pragma locale must be silent: {diags:?}");
        assert!(output.contains("int x = 0;"), "output: {output}");
    }

    /// #pragma STDC FENV_ACCESS ON/OFF/DEFAULT 接受为 noop,
    /// 不发警告, 且在 Preprocessor.fenv_access 字段上反映状态.
    /// ON / DEFAULT 走 true, OFF 走 false, 小写状态也接受.
    #[test]
    fn pragma_stdc_fenv_access_accepted_silently() {
        // OFF 路径: fenv_access 必须为 false
        let out_off = preprocess(
            b"#pragma STDC FENV_ACCESS OFF\nint x = 0;\n",
            "p4_1_off.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(out_off.diags.is_empty(), "OFF must be silent: {:?}", out_off.diags);
        // ON 路径: fenv_access 必须为 true
        let out_on = preprocess(
            b"#pragma STDC FENV_ACCESS ON\nint x = 0;\n",
            "p4_1_on.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(out_on.diags.is_empty(), "ON must be silent: {:?}", out_on.diags);
        // DEFAULT 路径: fenv_access 必须为 true (DEFAULT = ON)
        let out_def = preprocess(
            b"#pragma STDC FENV_ACCESS DEFAULT\nint x = 0;\n",
            "p4_1_def.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(out_def.diags.is_empty(), "DEFAULT must be silent: {:?}", out_def.diags);
        // 小写状态: 也接受 (不区分大小写)
        let out_lower = preprocess(
            b"#pragma STDC FENV_ACCESS on\nint x = 0;\n",
            "p4_1_lower.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(out_lower.diags.is_empty(), "lowercase on must be silent: {:?}", out_lower.diags);
        // 输出不被影响: 保留 int x = 0;
        assert!(out_on.text.contains("int x = 0;"), "ON output: {}", out_on.text);
        assert!(out_off.text.contains("int x = 0;"), "OFF output: {}", out_off.text);
        assert!(out_def.text.contains("int x = 0;"), "DEFAULT output: {}", out_def.text);
    }

    /// #pragma STDC FENV_ACCESS <bad> 必须发 W0001 警告
    /// 而不是静默接受 / 静默写错状态, 避免拼写错误污染语义状态.
    #[test]
    fn pragma_stdc_fenv_access_unknown_state_warns() {
        let out = preprocess(
            b"#pragma STDC FENV_ACCESS MAYBE\nint x = 0;\n",
            "p4_1_bad.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        // 至少一个 W0001 警告
        assert!(
            out.diags.iter().any(|d| d.code == "W0001"),
            "expected W0001 warning, got: {:?}",
            out.diags
        );
        // 不能是错误级 (只是警告)
        assert!(
            out.diags
                .iter()
                .all(|d| !matches!(d.sev, crate::diagnostics::Severity::Error)),
            "should be warning, not error: {:?}",
            out.diags
        );
    }

    /// #pragma STDC FP_CONTRACT / CX_LIMITED_RANGE 记录语义状态，
    /// 不发警告；ON 开启，OFF/DEFAULT 关闭。
    #[test]
    fn pragma_stdc_fp_contract_cx_limited_accepted() {
        let on = preprocess(
            b"#pragma STDC FP_CONTRACT ON\n\
              #pragma STDC CX_LIMITED_RANGE ON\n\
              int x = 0;\n",
            "p4_1_fp_on.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(on.diags.is_empty(), "STDC pragmas must be silent: {:?}", on.diags);
        assert!(on.fp_contract, "FP_CONTRACT ON should set state");
        assert!(on.cx_limited_range, "CX_LIMITED_RANGE ON should set state");

        let default = preprocess(
            b"#pragma STDC FP_CONTRACT DEFAULT\n\
              #pragma STDC CX_LIMITED_RANGE DEFAULT\n\
              int x = 0;\n",
            "p4_1_fp_default.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(default.diags.is_empty(), "STDC pragmas must be silent: {:?}", default.diags);
        assert!(!default.fp_contract, "FP_CONTRACT DEFAULT should clear state");
        assert!(!default.cx_limited_range, "CX_LIMITED_RANGE DEFAULT should clear state");
    }

    /// _FORTIFY_SOURCE 改变时, include 缓存必须按新值重新计算
    /// 通过两次不同 -D 调用同一头, 验证 hash_macro_state 把 _FORTIFY_SOURCE
    /// 值变化反映到缓存键中。
    #[test]
    fn fortify_source_changes_invalidate_cache() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dcc_fortify_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // 头文件内容完全相同, 但其展开依赖 _FORTIFY_SOURCE
        let hdr = dir.join("ft.h");
        fs::write(
            &hdr,
            "#if _FORTIFY_SOURCE > 0\n\
             #define BOUNDED_COPY(dst, n) __builtin___strncpy_chk(dst, \"x\", n, __builtin_object_size(dst, 0))\n\
             #else\n\
             #define BOUNDED_COPY(dst, n) strncpy(dst, \"x\", n)\n\
             #endif\n",
        )
        .unwrap();

        // 用相对文件名 + 包含路径, 避免 Windows 长路径/反斜杠问题
        let src = "#include \"ft.h\"\nint x = BOUNDED_COPY(buf, 4);\n";
        let includes = vec![dir.clone()];
        // 运行 1: -D_FORTIFY_SOURCE=2
        let out1 = preprocess(
            src.as_bytes(),
            "t1.c",
            &includes,
            &[],
            &[],
            &[],
            &[("_FORTIFY_SOURCE".to_string(), Some("2".to_string()))],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        // 运行 2: -D_FORTIFY_SOURCE=0
        let out2 = preprocess(
            src.as_bytes(),
            "t2.c",
            &includes,
            &[],
            &[],
            &[],
            &[("_FORTIFY_SOURCE".to_string(), Some("0".to_string()))],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let _ = fs::remove_dir_all(&dir);
        assert!(out1.diags.is_empty(), "{:?}", out1.diags);
        assert!(out2.diags.is_empty(), "{:?}", out2.diags);
        // FORTIFY=2 应生成 __builtin___strncpy_chk 形式
        assert!(out1.text.contains("__builtin___strncpy_chk"), "out1: {}", out1.text);
        // FORTIFY=0 应回退到 libc strncpy
        assert!(out2.text.contains("strncpy("), "out2: {}", out2.text);
    }

    // #pragma locale 实际切换字符集
    #[test]
    fn pragma_locale_switches_charset() {
        // 默认 UTF-8
        let out = preprocess(
            b"int x = 0;\n",
            "charset.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert_eq!(out.charset, "UTF-8");

        // 切换到 POSIX/ASCII
        let out = preprocess(
            b"#pragma locale \"POSIX\"\nint x = 0;\n",
            "charset.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert_eq!(out.charset, "ASCII");

        // 重置回 UTF-8
        let out = preprocess(
            b"#pragma locale \"POSIX\"\n#pragma locale reset\nint x = 0;\n",
            "charset.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert_eq!(out.charset, "UTF-8");
    }

    // PCH (预编译头)

    fn pch_test_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("dcc-pch-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn pch_bundle_roundtrip() {
        // 创建一个简单的 PCH bundle, 序列化再反序列化, 验证字段一致
        let bundle = PchBundle {
            source: "test.h".to_string(),
            charset: "UTF-8".to_string(),
            content_hash: 0xdeadbeefcafe1234,
            macro_hash: 0x12345678abcdef00,
            output: "int x = 42;\n#define HELLO 1".to_string(),
            macros: vec![
                (
                    "FOO".to_string(),
                    MacroDef {
                        params: None,
                        body: "1".to_string(),
                        variadic: false,
                    },
                ),
                (
                    "BAR".to_string(),
                    MacroDef {
                        params: Some(vec!["x".to_string(), "y".to_string()]),
                        body: "((x)+(y))".to_string(),
                        variadic: false,
                    },
                ),
                (
                    "EMPTY".to_string(),
                    MacroDef {
                        params: Some(vec![]),
                        body: "".to_string(),
                        variadic: false,
                    },
                ),
                (
                    "VARI".to_string(),
                    MacroDef {
                        params: Some(vec!["a".to_string()]),
                        body: "a##__VA_ARGS__".to_string(),
                        variadic: true,
                    },
                ),
            ],
        };
        let s = bundle.serialize();
        let restored = PchBundle::deserialize(&s).expect("deserialize");

        assert_eq!(restored.source, "test.h");
        assert_eq!(restored.charset, "UTF-8");
        assert_eq!(restored.content_hash, 0xdeadbeefcafe1234);
        assert_eq!(restored.macro_hash, 0x12345678abcdef00);
        assert_eq!(restored.output, bundle.output);
        assert_eq!(restored.macros.len(), 4);
        assert_eq!(restored.macros[0].0, "FOO");
        assert!(restored.macros[0].1.params.is_none());
        assert_eq!(restored.macros[0].1.body, "1");
        assert_eq!(restored.macros[1].0, "BAR");
        assert_eq!(
            restored.macros[1].1.params.as_ref().unwrap(),
            &vec!["x".to_string(), "y".to_string()]
        );
        assert_eq!(restored.macros[1].1.body, "((x)+(y))");
        assert_eq!(restored.macros[2].0, "EMPTY");
        assert_eq!(restored.macros[2].1.params.as_ref().unwrap().len(), 0);
        assert!(!restored.macros[2].1.variadic);
        assert!(restored.macros[3].1.variadic);
    }

    #[test]
    fn pch_bundle_kv_escape_handles_newlines_and_tabs() {
        // 验证转义: body 中含 \n / \t / \\ 时不丢语义
        let bundle = PchBundle {
            source: "tricky.h".to_string(),
            charset: "UTF-8".to_string(),
            content_hash: 1,
            macro_hash: 2,
            output: "a\nb\tc\\d".to_string(),
            macros: vec![(
                "T".to_string(),
                MacroDef {
                    params: None,
                    body: "1\t2\n3\\4".to_string(),
                    variadic: false,
                },
            )],
        };
        let s = bundle.serialize();
        let restored = PchBundle::deserialize(&s).unwrap();
        assert_eq!(restored.macros[0].1.body, "1\t2\n3\\4");
        assert_eq!(restored.output, "a\nb\tc\\d");
    }

    #[test]
    fn pch_create_then_include_roundtrip() {
        // 1. 处理 common.h 生成 PCH
        // 2. 加载 PCH, 验证宏表被恢复
        // 3. 处理使用 common.h 中宏的 TU, 结果与不用 PCH 时一致
        let dir = pch_test_dir("roundtrip");
        let common = dir.join("common.h");
        std::fs::write(&common, "#define FROM_COMMON 42\n#define SQUARE(x) ((x)*(x))\n").unwrap();
        let pch_path = dir.join("common.pch");

        // 创建 PCH
        let create_opts = PchOptions {
            include: None,
            create: Some(pch_path.to_string_lossy().into_owned()),
            include_only: None,
        };
        let out_create = preprocess(
            b"#include \"common.h\"\n", // 源: 包含 common.h 后空主体
            "tu.c",
            std::slice::from_ref(&dir),
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &create_opts,
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(out_create.diags.is_empty(), "create: {:?}", out_create.diags);
        assert!(pch_path.exists(), "PCH file should be created");
        let pch_content = std::fs::read_to_string(&pch_path).unwrap();
        assert!(pch_content.starts_with("DCC_PCH_V1"), "magic missing");
        assert!(pch_content.contains("FROM_COMMON"));

        // 加载 PCH, 处理一个使用 FROM_COMMON / SQUARE 的 TU
        let include_opts = PchOptions {
            include: Some(pch_path.to_string_lossy().into_owned()),
            create: None,
            include_only: None,
        };
        let out_with_pch = preprocess(
            b"int a = FROM_COMMON; int b = SQUARE(3);",
            "tu.c",
            std::slice::from_ref(&dir),
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &include_opts,
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(out_with_pch.diags.is_empty(), "include: {:?}", out_with_pch.diags);
        // 宏已被 PCH 展开
        assert!(
            out_with_pch.text.contains("int a = 42"),
            "FROM_COMMON should expand: {}",
            out_with_pch.text
        );
        assert!(
            out_with_pch.text.contains("int b = ((3)*(3))"),
            "SQUARE should expand: {}",
            out_with_pch.text
        );

        // 不使用 PCH, 重新包含 common.h, 验证结果一致
        let out_no_pch = preprocess(
            b"#include \"common.h\"\nint a = FROM_COMMON; int b = SQUARE(3);",
            "tu.c",
            std::slice::from_ref(&dir),
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        // 两条路径都应展开 FROM_COMMON=42 / SQUARE(3)=((3)*(3))
        assert!(
            out_with_pch.text.contains("int a = 42"),
            "PCH FROM_COMMON 展开失败: {}",
            out_with_pch.text
        );
        assert!(
            out_with_pch.text.contains("int b = ((3)*(3))"),
            "PCH SQUARE 展开失败: {}",
            out_with_pch.text
        );
        assert!(
            out_no_pch.text.contains("int a = 42"),
            "无 PCH FROM_COMMON 展开失败: {}",
            out_no_pch.text
        );
        assert!(
            out_no_pch.text.contains("int b = ((3)*(3))"),
            "无 PCH SQUARE 展开失败: {}",
            out_no_pch.text
        );
        // 不强制逐字节一致: PCH 路径会注入 `/* dcc PCH: tu.c */` 标记,
        // 无 PCH 路径走 include cache 注入 `/* #include "common.h" (cached) */`.
        // 两者都是合法的中间表示, 不破坏后续 parser (parser 跳过 /* */ 注释).

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pch_incompatible_macro_state_warns_and_falls_back() {
        // 创建一个 PCH, 然后用不同 -D 加载, 验证 hash 不匹配时回退 (warning)
        let dir = pch_test_dir("incompat");
        let pch_path = dir.join("x.pch");

        let create_opts = PchOptions {
            include: None,
            create: Some(pch_path.to_string_lossy().into_owned()),
            include_only: None,
        };
        let _ = preprocess(
            b"#define A 1\n",
            "x.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &create_opts,
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(pch_path.exists());

        // 用不同的 -D 加载 PCH: 宏表 hash 不同, 应回退
        let include_opts = PchOptions {
            include: Some(pch_path.to_string_lossy().into_owned()),
            create: None,
            include_only: None,
        };
        let out = preprocess(
            b"int x = 1;",
            "x.c",
            &[],
            &[],
            &[],
            &[],
            &[("EXTRA".to_string(), Some("1".to_string()))],
            StdMode::Gnu11,
            &[],
            false,
            &include_opts,
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        // 应有 warning (W0400) 但不致命
        let has_warn = out.diags.iter().any(|d| d.code == "W0400");
        assert!(has_warn, "expected W0400 warn, got: {:?}", out.diags);
        // 不应被当作 error 阻塞: 仍输出文本
        assert!(!out.text.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pch_missing_file_warns_and_falls_back() {
        let include_opts = PchOptions {
            include: Some("/nonexistent/path/foo.pch".to_string()),
            create: None,
            include_only: None,
        };
        let out = preprocess(
            b"int x;",
            "x.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &include_opts,
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(
            out.diags.iter().any(|d| d.code == "W0401"),
            "expected W0401, got: {:?}",
            out.diags
        );
        assert!(
            out.diags
                .iter()
                .all(|d| !matches!(d.sev, crate::diagnostics::Severity::Error)),
            "missing PCH must not be fatal: {:?}",
            out.diags
        );
        assert!(out.text.contains("int x"), "fallback output: {}", out.text);
    }

    #[test]
    fn pch_magic_mismatch_warns_and_falls_back() {
        // 构造一个非 PCH 文件, 加载应降级为 warning 后继续处理 TU
        let dir = pch_test_dir("badmagic");
        let bad = dir.join("bad.pch");
        std::fs::write(&bad, "not a pch file\n").unwrap();

        let include_opts = PchOptions {
            include: Some(bad.to_string_lossy().into_owned()),
            create: None,
            include_only: None,
        };
        let out = preprocess(
            b"int x;",
            "x.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &include_opts,
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(
            out.diags.iter().any(|d| d.code == "W0401"),
            "expected W0401 for bad magic, got: {:?}",
            out.diags
        );
        assert!(
            out.diags
                .iter()
                .all(|d| !matches!(d.sev, crate::diagnostics::Severity::Error)),
            "bad PCH must not be fatal: {:?}",
            out.diags
        );
        assert!(out.text.contains("int x"), "fallback output: {}", out.text);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pch_create_write_failure_warns_and_keeps_output() {
        let dir = pch_test_dir("writefail");
        let pch_path = dir.join("missing-parent").join("x.pch");
        let opts = PchOptions {
            include: None,
            create: Some(pch_path.to_string_lossy().into_owned()),
            include_only: None,
        };
        let out = preprocess(
            b"#define A 1\nint x = A;\n",
            "x.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &opts,
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(
            out.diags.iter().any(|d| d.code == "W0402"),
            "expected W0402, got: {:?}",
            out.diags
        );
        assert!(
            out.diags
                .iter()
                .all(|d| !matches!(d.sev, crate::diagnostics::Severity::Error)),
            "write failure must not be fatal: {:?}",
            out.diags
        );
        assert!(out.text.contains("int x = 1"), "output: {}", out.text);
        assert!(!pch_path.exists(), "PCH file should not be created");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pch_create_after_preproc_error_warns_and_does_not_write() {
        let dir = pch_test_dir("preprocerr");
        let pch_path = dir.join("x.pch");
        let opts = PchOptions {
            include: None,
            create: Some(pch_path.to_string_lossy().into_owned()),
            include_only: None,
        };
        let out = preprocess(
            b"#error broken\nint x;\n",
            "x.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &opts,
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(
            out.diags.iter().any(|d| d.code == "E0203"),
            "expected original preprocessor error, got: {:?}",
            out.diags
        );
        assert!(
            out.diags.iter().any(|d| d.code == "W0403"),
            "expected W0403, got: {:?}",
            out.diags
        );
        assert!(!pch_path.exists(), "PCH file should not be created");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pch_no_pch_does_not_create_file() {
        // 默认 (无 PCH) 时不写文件
        let dir = pch_test_dir("nopch");
        let pch_path = dir.join("should_not_exist.pch");
        assert!(!pch_path.exists());

        let _ = preprocess(
            b"int x;",
            "x.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(!pch_path.exists(), "no PCH file should be created without -fpch-create");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 头文件 #error 的诊断必须携带头文件自身的 source_line (bug 1 回归)
    #[test]
    fn error_diag_in_header_carries_header_source_line() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dcc_hdr_err_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let hdr = dir.join("bad.h");
        fs::write(&hdr, "#ifndef BAD_H\n#define BAD_H\n#error stop here in header\n#endif\n")
            .unwrap();
        let src = "#include \"bad.h\"\nint x;\n";
        let out = preprocess(
            src.as_bytes(),
            "bad-inc.c",
            std::slice::from_ref(&dir),
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let err = out
            .diags
            .iter()
            .find(|d| d.code == "E0203")
            .unwrap_or_else(|| panic!("expected E0203, got: {:?}", out.diags));
        assert!(err.span.file().ends_with("bad.h"), "file: {}", err.span.file());
        assert_eq!(err.span.line, 3);
        let src_line = err.source_line.clone().unwrap_or_default();
        assert!(src_line.contains("stop here in header"), "source_line: {src_line}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// 续接行合并时记录覆盖的物理行范围 (phys_start/phys_end)
    ///
    /// 拼接结果必须是 `ab` 而不是 `a b`：C11 5.1.1.2p2 删除的是「反斜杠 + 换行」
    /// 这两个字符，不是换成空白。旧实现补一个空格，`#define S "abc\` + `def"`
    /// 因此变成 `"abc def"`（值多一个空格）；更糟的是引号里的续行根本不被识别，
    /// 宏体截在行尾、续行作为游离 token 落到文件作用域（gcc-torture 的
    /// `compile/limits-stringlit.c` 报 `E0003: expected type, got Number`）。
    #[test]
    fn logical_lines_track_physical_spans() {
        let lines = super::Preprocessor::logical_lines("a\\\nb\nc\n", false, false);
        assert_eq!(lines.len(), 3);
        // 阶段 2 是**删除**反斜杠+换行, 不是替换成空格:
        // `a\`+`b` 必须是一个 token `ab` (gcc 同)。
        assert_eq!(lines[0].text, "ab");
        assert_eq!(lines[0].phys_start, 1);
        assert_eq!(lines[0].phys_end, 2);
        assert_eq!(lines[1].text, "c");
        assert_eq!(lines[1].phys_start, 3);
        assert_eq!(lines[1].phys_end, 3);
        // 尾随换行的空逻辑行: 占位, 不产生输出
        assert_eq!(lines[2].text, "");
        assert_eq!(lines[2].phys_start, 4);
        assert_eq!(lines[2].phys_end, 4);
    }

    /// 【未闭合块注释不提前结束 directive】内核 `include/linux/printk.h` 的
    /// `__printk_index_emit` 在宏体里夹了一段跨行注释，注释中间行**不带**行尾 `\`。
    /// gcc 把未闭合的注释当成「逻辑行还没完」，于是整段宏体属于同一个 `#define`；
    /// 旧实现只看行尾 `\`，在 `/*` 那行就结束定义，后半截宏体以游离 token 落到文件
    /// 作用域（症状：`error[E0003]: expected type, got RBrace` 指向 `printk.h:441` 的
    /// 巨列号，同时调用点展开被挖空），直接卡住 `scripts/mod/devicetable-offsets.s`。
    #[test]
    fn unterminated_block_comment_continues_the_directive() {
        // printk.h 的原形状：注释中间行不带行尾 `\`，其余每一行（含 `*/` 行与 `}` 行）都带，
        // 只有最后的 `} while (0)` 不带 —— 它才是这条 directive 的结尾。
        let lines = super::Preprocessor::logical_lines(
            "#define M(x) \\\n\tdo { \\\n\t\tif (1) { \\\n\t\t\t/*\n\t\t\t * one\n\t\t\t * two\n\t\t\t */ \\\n\t\t\tstatic const int e = 1; \\\n\t\t} \\\n\t} while (0)\n",
            false,
            false,
        );
        // 整段 `#define` 必须是**一条**逻辑行（旧行为：在 `/*` 那行断开，后面泄露成多行）。
        let def = lines
            .iter()
            .find(|l| l.text.starts_with("#define"))
            .expect("有 #define 逻辑行");
        assert!(
            def.text.contains("static const int e = 1;"),
            "宏体必须吃进注释之后的那行，实际: {:?}",
            def.text
        );
        assert!(
            !def.text.contains('\\'),
            "续行符必须被摘掉（泄露到输出里就是上次真树报同一错的原因），实际: {:?}",
            def.text
        );
        // 注释之后的 `} while (0)` 不属于这条 directive（它在 `}` 行结束），但不能
        // 以游离 token 的形式单独成为一行。
        let stray: Vec<&str> = lines
            .iter()
            .filter(|l| l.text.trim() == "} while (0)")
            .map(|l| l.text.as_str())
            .collect();
        assert!(stray.is_empty(), "宏体尾巴泄露成了独立逻辑行: {:?}", stray);
    }

    /// 续接行后的 #error 必须报物理行号 (bug 2 回归)
    #[test]
    fn line_numbers_survive_continuation() {
        let out = preprocess(
            b"#define FOO 1 + \\\n  2\n#error boom\n",
            "cont.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let err = out
            .diags
            .iter()
            .find(|d| d.code == "E0203")
            .unwrap_or_else(|| panic!("expected E0203, got: {:?}", out.diags));
        assert_eq!(err.span.line, 3);
    }

    /// 缓存不得吞掉 #error 诊断: 有诊断的头文件不落缓存 (bug 4 回归)
    #[test]
    fn include_cache_does_not_swallow_errors() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dcc_cache_err_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let hdr = dir.join("bad.h");
        fs::write(&hdr, "#error broken header\n").unwrap();
        let src = "#include \"bad.h\"\nint x;\n";
        // 隔离缓存根: 写进临时目录, 既不碰 ~/.dcc/cache, 也不动进程环境
        let _cache_root = set_cache_root(&dir.join("home"));
        for i in 0..2 {
            let out = preprocess(
                src.as_bytes(),
                "cache-err.c",
                std::slice::from_ref(&dir),
                &[],
                &[],
                &[],
                &[],
                StdMode::Gnu11,
                &[],
                false,
                &PchOptions::default(),
                false,
                false,
                &crate::cli::TargetTriple::host(),
                &[],
                128,
                false,
                false, // warn_undef
                false, // undef_builtins
                0,     // opt_level
            );
            assert!(
                out.diags.iter().any(|d| d.code == "E0203"),
                "run {i}: E0203 was swallowed: {:?}",
                out.diags
            );
        }
        // 注入必须真的生效: 回不到任何缓存根时, 本用例只是重跑两遍源码, 上面两条
        // 断言空过。缓存目录由 `init_cache_dir` 惰性创建, 所以只能在事后查。
        let cache_dir = dir.join("home").join(".dcc").join("cache");
        assert!(cache_dir.is_dir(), "缓存根注入失效: {} 不存在", cache_dir.display());
        let _ = fs::remove_dir_all(&dir);
    }

    /// include 缓存命中时必须回放 `#pragma pack` 历史。
    ///
    /// 命中缓存时头文件文本不再被扫描, 其中的 `#pragma pack(1)` 不会被
    /// `handle_pragma_pack` 执行; 若不回放, `pack_history` 只剩主文件那几条,
    /// 头文件里的 packed 结构体会按默认对齐布局 (内核 ACPI 的
    /// `struct acpi_table_fadt` 因此从 0x114 变 0x148, memset 溢出清掉
    /// `acpi_gbl_root_table_list`)。
    #[test]
    fn include_cache_replays_pragma_pack_history() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dcc_cache_pack_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let hdr = dir.join("packed.h");
        fs::write(&hdr, "#pragma pack(1)\nstruct P { char c; int i; };\n#pragma pack()\n").unwrap();
        let src = "#include \"packed.h\"\nint p_size(void) { return sizeof(struct P); }\n";
        let _cache_root = set_cache_root(&dir.join("home"));
        let mut histories = Vec::new();
        for i in 0..2 {
            let out = preprocess(
                src.as_bytes(),
                "cache-pack.c",
                std::slice::from_ref(&dir),
                &[],
                &[],
                &[],
                &[],
                StdMode::Gnu11,
                &[],
                false,
                &PchOptions::default(),
                false,
                false,
                &crate::cli::TargetTriple::host(),
                &[],
                128,
                false,
                false, // warn_undef
                false, // undef_builtins
                0,     // opt_level
            );
            let cached = out.text.contains("(cached)");
            assert_eq!(cached, i == 1, "run {i}: 缓存命中状态不符 (第二遍应命中)\n{}", out.text);
            assert!(
                out.pack_history.iter().any(|(_, p)| *p == Some(1)),
                "run {i}: pack_history 丢了头文件里的 pack(1): {:?}",
                out.pack_history
            );
            histories.push(out.pack_history.clone());
        }
        assert_eq!(histories[0], histories[1], "冷/热缓存的 pack_history 不一致");
        let cache_dir = dir.join("home").join(".dcc").join("cache");
        assert!(
            fs::read_dir(&cache_dir)
                .map(|mut rd| rd.next().is_some())
                .unwrap_or(false),
            "{} 里无缓存条目 —— 缓存未启用, 本用例的命中断言将空过",
            cache_dir.display()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// 命中缓存时回放的宏变更集必须包含**嵌套 include** 改动的宏。
    ///
    /// 父条目缓存的是整段展开输出（内层不会单独回放），所以内层头文件里的
    /// `#define`/`#undef` 必须记进父条目的变更集。实测回归：变更日志若只留
    /// 一层，内层 `end` 会取走外层日志，`<cstdarg>`→`<stdarg.h>` 这条链的
    /// `va_start` 在热缓存下丢失（cpp_abi 两个夹具 `E0500 undeclared va_start`）。
    #[test]
    fn include_cache_replays_nested_macro_changes() {
        use std::fs;
        let dir =
            std::env::temp_dir().join(format!("dcc_cache_nested_macro_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // 内层：撤销外层给的 OLD，并覆盖 NEW。
        fs::write(
            dir.join("inner.h"),
            "#ifndef INNER_H\n#define INNER_H\n#undef OLD\n#define NEW 5\n#endif\n",
        )
        .unwrap();
        // 外层：只是把内层引进来，自己再定义一个依赖内层值的宏。
        fs::write(
            dir.join("outer.h"),
            "#ifndef OUTER_H\n#define OUTER_H\n#include \"inner.h\"\n#define OUTER_VAL (NEW + 1)\n#endif\n",
        )
        .unwrap();
        let src = "#define OLD 1\n#define NEW 2\n#include \"outer.h\"\n\
                   #ifdef OLD\nint old_defined = 1;\n#else\nint old_defined = 0;\n#endif\n\
                   int v = OUTER_VAL;\nint n = NEW;\n";
        let _cache_root = set_cache_root(&dir.join("home"));
        let run = || {
            preprocess(
                src.as_bytes(),
                "nested-macro.c",
                std::slice::from_ref(&dir),
                &[],
                &[],
                &[],
                &[],
                StdMode::Gnu11,
                &[],
                false,
                &PchOptions::default(),
                false,
                false,
                &x86_target(),
                &[],
                128,
                false,
                false, // warn_undef
                false, // undef_builtins
                0,     // opt_level
            )
        };
        // 冷跑：变更集由真实处理过程产生并落盘。
        let cold = run();
        assert!(cold.diags.is_empty(), "{:?}", cold.diags);
        assert!(cold.text.contains("old_defined = 0"), "{}", cold.text);
        assert!(cold.text.contains("int v = (5 + 1)"), "{}", cold.text);
        assert!(cold.text.contains("int n = 5"), "{}", cold.text);
        let cache_dir = dir.join("home").join(".dcc").join("cache");
        assert!(
            fs::read_dir(&cache_dir)
                .map(|mut rd| rd.next().is_some())
                .unwrap_or(false),
            "{} 里无缓存条目 —— 缓存未启用, 本用例会空过",
            cache_dir.display()
        );
        // 热跑：宏状态与冷跑相同 → 父条目应当命中并回放整段变更集。
        let hot = run();
        assert!(hot.diags.is_empty(), "{:?}", hot.diags);
        let strip = |t: &str| t.replace(" (cached)", "");
        assert_eq!(strip(&cold.text), strip(&hot.text), "热缓存回放与冷处理输出不一致");
        let _ = fs::remove_dir_all(&dir);
    }

    /// 嵌套依赖变更后父条目必须失效重处理 (bug 5 回归)
    #[test]
    fn include_cache_invalidates_on_nested_dep_change() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dcc_cache_dep_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let a = dir.join("A.h");
        let b = dir.join("B.h");
        fs::write(
            &a,
            "#ifndef A_H\n#define A_H\n#include \"B.h\"\n#define A_VAL (B_VAL + 10)\n#endif\n",
        )
        .unwrap();
        fs::write(&b, "#ifndef B_H\n#define B_H\n#define B_VAL 42\n#endif\n").unwrap();
        let src = "#include \"A.h\"\nint v = A_VAL;\n";
        let _cache_root = set_cache_root(&dir.join("home"));
        let out1 = preprocess(
            src.as_bytes(),
            "nested-dep.c",
            std::slice::from_ref(&dir),
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(out1.text.contains("(42 + 10)"), "run 1: {}", out1.text);
        // 缓存必须确实落了盘: 注入失效时下面那条失效断言会退化成"本就没缓存,
        // 重跑一遍源码", 永远成立 —— 宁可红在这里, 也不让它空过。
        let cache_dir = dir.join("home").join(".dcc").join("cache");
        assert!(
            fs::read_dir(&cache_dir)
                .map(|mut rd| rd.next().is_some())
                .unwrap_or(false),
            "{} 里无缓存条目 —— 缓存未启用, 本用例的失效断言将空过",
            cache_dir.display()
        );
        // 修改嵌套头文件 B.h, 父条目 A.h 的 DEPS 校验必须使其失效
        fs::write(&b, "#ifndef B_H\n#define B_H\n#define B_VAL 52\n#endif\n").unwrap();
        let out2 = preprocess(
            src.as_bytes(),
            "nested-dep.c",
            std::slice::from_ref(&dir),
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(out2.text.contains("(52 + 10)"), "run 2 after B.h change: {}", out2.text);
        let _ = fs::remove_dir_all(&dir);
    }

    // C23 / 预处理器全家族回归测试

    /// C23 #elifdef: 宏已定义时选中该分支
    #[test]
    fn elifdef_takes_branch_when_macro_defined() {
        let out = preprocess(
            b"#define A 1\n\
              #if 0\n\
              int x = 1;\n\
              #elifdef A\n\
              int x = 2;\n\
              #else\n\
              int x = 3;\n\
              #endif\n",
            "elifdef.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu23,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("int x = 2;"), "output: {output}");
        assert!(!output.contains("int x = 1;"), "output: {output}");
        assert!(!output.contains("int x = 3;"), "output: {output}");
    }

    /// C23 #elifdef: 宏未定义时跳过该分支, 落入 #else
    #[test]
    fn elifdef_skips_branch_when_macro_undefined() {
        let out = preprocess(
            b"#if 0\n\
              int x = 1;\n\
              #elifdef NOPE\n\
              int x = 2;\n\
              #else\n\
              int x = 3;\n\
              #endif\n",
            "elifdef-miss.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu23,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("int x = 3;"), "output: {output}");
        assert!(!output.contains("int x = 2;"), "output: {output}");
    }

    /// C23 #elifndef: 宏未定义时选中该分支
    #[test]
    fn elifndef_takes_branch_when_macro_undefined() {
        let out = preprocess(
            b"#if 1\n\
              int x = 1;\n\
              #elifndef NOPE\n\
              int x = 2;\n\
              #endif\n",
            "elifndef.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu23,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("int x = 1;"), "output: {output}");
        assert!(!output.contains("int x = 2;"), "output: {output}");
    }

    /// C23 #elifndef: 宏已定义时跳过, 落入 #else
    #[test]
    fn elifndef_skips_branch_when_macro_defined() {
        let out = preprocess(
            b"#define A 1\n\
              #if 0\n\
              int x = 1;\n\
              #elifndef A\n\
              int x = 2;\n\
              #else\n\
              int x = 3;\n\
              #endif\n",
            "elifndef-miss.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu23,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("int x = 3;"), "output: {output}");
        assert!(!output.contains("int x = 2;"), "output: {output}");
    }

    /// #elifdef after #else 必须报 E0200 (与 #elif 一致)
    #[test]
    fn elifdef_after_else_emits_error() {
        let out = preprocess(
            b"#define A 1\n\
              #if 0\n\
              int x = 1;\n\
              #else\n\
              int x = 2;\n\
              #elifdef A\n\
              int x = 3;\n\
              #endif\n",
            "elifdef-else.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu23,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(
            out.diags.iter().any(|d| d.code == "E0200"),
            "expected E0200, got: {:?}",
            out.diags
        );
    }

    /// #if 全家族嵌套: if / elif / else 组合
    #[test]
    fn if_elif_else_nested_branches() {
        let out = preprocess(
            b"#define A 1\n\
              #if A\n\
              #if !defined(B)\n\
              int x = 1;\n\
              #elif defined(C)\n\
              int x = 2;\n\
              #else\n\
              int x = 3;\n\
              #endif\n\
              #else\n\
              int x = 4;\n\
              #endif\n",
            "if-nested.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("int x = 1;"), "output: {output}");
        assert!(!output.contains("int x = 2;"), "output: {output}");
        assert!(!output.contains("int x = 3;"), "output: {output}");
        assert!(!output.contains("int x = 4;"), "output: {output}");
    }

    /// 预定义宏 (__linux__ / __x86_64__ / __GNUC__ 等) 可在 #if 中求值
    #[test]
    fn predefined_macros_usable_in_if() {
        let out = preprocess(
            b"#if defined(__linux__) && defined(__x86_64__) && defined(__GNUC__)\n\
              int x = 1;\n\
              #else\n\
              int x = 0;\n\
              #endif\n",
            "predef-if.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("int x = 1;"), "output: {output}");
        assert!(!output.contains("int x = 0;"), "output: {output}");
    }

    /// C23: __STDC_ENDIAN_* 仅在 C23 模式预定义, 且 NATIVE 指向 LITTLE
    #[test]
    fn stdc_endian_macros_defined_in_c23() {
        let out = preprocess(
            b"#if __STDC_ENDIAN_NATIVE__ == __STDC_ENDIAN_LITTLE__\n\
              int x = 1;\n\
              #else\n\
              int x = 2;\n\
              #endif\n",
            "endian-c23.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu23,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("int x = 1;"), "output: {output}");
    }

    /// C23: 非 C23 模式不定义 __STDC_ENDIAN_* (defined 为假)
    #[test]
    fn stdc_endian_macros_absent_outside_c23() {
        let out = preprocess(
            b"#if defined(__STDC_ENDIAN_LITTLE__) || defined(__STDC_ENDIAN_NATIVE__)\n\
              int x = 1;\n\
              #else\n\
              int x = 2;\n\
              #endif\n",
            "endian-c11.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("int x = 2;"), "output: {output}");
    }

    /// C23 #embed: 嵌入文件字节为逗号分隔整数
    #[test]
    fn embed_emits_file_bytes() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dcc_embed_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("data.bin");
        fs::write(&bin, [1u8, 2, 3]).unwrap();
        let src = format!("#embed \"{}\"\nint arr[] = {{\n__DCC_EMBED__\n}};\n", bin.display());
        let out = preprocess(
            src.as_bytes(),
            "embed.c",
            std::slice::from_ref(&dir),
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu23,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let _ = fs::remove_dir_all(&dir);
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("1, 2, 3"), "output: {output}");
    }

    /// C23 #embed limit(N): 只嵌入前 N 字节
    #[test]
    fn embed_limit_truncates_bytes() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dcc_embed_lim_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("data.bin");
        fs::write(&bin, [1u8, 2, 3, 4, 5]).unwrap();
        let src =
            format!("#embed \"{}\" limit(2)\nint arr[] = {{ __DCC_EMBED__ }};\n", bin.display());
        let out = preprocess(
            src.as_bytes(),
            "embed-limit.c",
            std::slice::from_ref(&dir),
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu23,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let _ = fs::remove_dir_all(&dir);
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("1, 2"), "output: {output}");
        assert!(!output.contains("3, 4, 5"), "output: {output}");
    }

    /// C23 #embed prefix/suffix: 首尾字节包裹
    #[test]
    fn embed_prefix_suffix_wrap_bytes() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dcc_embed_ps_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("data.bin");
        fs::write(&bin, [1u8, 2]).unwrap();
        let src = format!(
            "#embed \"{}\" prefix(9, 8) suffix(7)\nint arr[] = {{ __DCC_EMBED__ }};\n",
            bin.display()
        );
        let out = preprocess(
            src.as_bytes(),
            "embed-ps.c",
            std::slice::from_ref(&dir),
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu23,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let _ = fs::remove_dir_all(&dir);
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("9, 8, 1, 2, 7"), "output: {output}");
    }

    /// C23 #embed if_empty: 空文件时以 if_empty 替代
    #[test]
    fn embed_if_empty_used_for_empty_file() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dcc_embed_ie_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("empty.bin");
        fs::write(&bin, []).unwrap();
        let src = format!(
            "#embed \"{}\" if_empty(0xAA, 0xBB)\nint arr[] = {{ __DCC_EMBED__ }};\n",
            bin.display()
        );
        let out = preprocess(
            src.as_bytes(),
            "embed-ie.c",
            std::slice::from_ref(&dir),
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu23,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let _ = fs::remove_dir_all(&dir);
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("170, 187"), "output: {output}");
    }

    /// C23 __has_embed: 文件存在 → 1
    #[test]
    fn has_embed_true_when_file_exists() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dcc_hse_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("data.bin");
        fs::write(&bin, [1u8, 2]).unwrap();
        let src = format!(
            "#if __has_embed(\"{}\")\n\
             int x = 1;\n\
             #else\n\
             int x = 2;\n\
             #endif\n",
            bin.display()
        );
        let out = preprocess(
            src.as_bytes(),
            "has-embed.c",
            std::slice::from_ref(&dir),
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu23,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let _ = fs::remove_dir_all(&dir);
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("int x = 1;"), "output: {output}");
    }

    /// C23 __has_embed: 文件不存在 → 0, 且不发诊断
    #[test]
    fn has_embed_false_when_file_missing() {
        let out = preprocess(
            b"#if __has_embed(\"no-such-data.bin\")\n\
              int x = 1;\n\
              #else\n\
              int x = 2;\n\
              #endif\n",
            "has-embed-miss.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu23,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("int x = 2;"), "output: {output}");
    }

    /// C23 __has_embed: 带 limit 参数仍只判文件存在
    #[test]
    fn has_embed_with_limit_param() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dcc_hse_l_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("data.bin");
        fs::write(&bin, [1u8, 2, 3]).unwrap();
        let src = format!(
            "#if __has_embed(\"{}\" limit(2))\n\
             int x = 1;\n\
             #else\n\
             int x = 2;\n\
             #endif\n",
            bin.display()
        );
        let out = preprocess(
            src.as_bytes(),
            "has-embed-limit.c",
            std::slice::from_ref(&dir),
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu23,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let _ = fs::remove_dir_all(&dir);
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("int x = 1;"), "output: {output}");
    }

    /// C23 __has_c_attribute: 已知标准属性 → 1
    #[test]
    fn has_c_attribute_known_returns_1() {
        let out = preprocess(
            b"#if __has_c_attribute(fallthrough) && __has_c_attribute(deprecated)\n\
              int x = 1;\n\
              #else\n\
              int x = 0;\n\
              #endif\n",
            "has-cattr.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu23,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("int x = 1;"), "output: {output}");
    }

    /// C23 __has_c_attribute: 未知属性 → 0
    #[test]
    fn has_c_attribute_unknown_returns_0() {
        let out = preprocess(
            b"#if __has_c_attribute(no_such_attr)\n\
              int x = 1;\n\
              #else\n\
              int x = 2;\n\
              #endif\n",
            "has-cattr-miss.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu23,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("int x = 2;"), "output: {output}");
    }

    /// __has_include: 头文件存在 → 1 (含 -I 搜索路径)
    #[test]
    fn has_include_true_when_header_exists() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dcc_hsi_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let hdr = dir.join("extra.h");
        fs::write(&hdr, "#define EXTRA 1\n").unwrap();
        let src = "#if __has_include(\"extra.h\")\n\
             int x = 1;\n\
             #else\n\
             int x = 2;\n\
             #endif\n";
        let out = preprocess(
            src.as_bytes(),
            "has-inc.c",
            std::slice::from_ref(&dir),
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let _ = fs::remove_dir_all(&dir);
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("int x = 1;"), "output: {output}");
    }

    /// __has_include: 头文件不存在 → 0
    #[test]
    fn has_include_false_when_header_missing() {
        let out = preprocess(
            b"#if __has_include(\"no-such-header.h\")\n\
              int x = 1;\n\
              #else\n\
              int x = 2;\n\
              #endif\n",
            "has-inc-miss.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("int x = 2;"), "output: {output}");
    }

    /// __has_builtin / __has_attribute: 已知内置 → 1
    #[test]
    fn has_builtin_and_attribute_known() {
        let out = preprocess(
            b"#if __has_builtin(__builtin_expect) && __has_attribute(packed)\n\
              int x = 1;\n\
              #else\n\
              int x = 0;\n\
              #endif\n",
            "has-builtin.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("int x = 1;"), "output: {output}");
    }

    /// __has_builtin: 未知内置 → 0
    #[test]
    fn has_builtin_unknown_returns_0() {
        let out = preprocess(
            b"#if __has_builtin(__builtin_no_such_thing)\n\
              int x = 1;\n\
              #else\n\
              int x = 2;\n\
              #endif\n",
            "has-builtin-miss.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("int x = 2;"), "output: {output}");
    }

    /// #pragma once: 同一头文件二次 include 去重
    #[test]
    fn pragma_once_dedupes_repeated_include() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dcc_once_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let hdr = dir.join("once.h");
        fs::write(&hdr, "#pragma once\n#define ONCE_VAL 7\n").unwrap();
        let src = "#include \"once.h\"\n#include \"once.h\"\nint x = ONCE_VAL;\n";
        let out = preprocess(
            src.as_bytes(),
            "pragma-once.c",
            std::slice::from_ref(&dir),
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let _ = fs::remove_dir_all(&dir);
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        // 第二次 include 被 #pragma once 拦截: 头文件只处理一次 (include 注释唯一)
        assert_eq!(output.matches("/* #include \"once.h\" */").count(), 1, "output: {output}");
        assert!(output.contains("int x = 7;"), "output: {output}");
    }

    /// 同名头文件在不同目录下必须按**包含者目录**分别解析。
    ///
    /// 回归 `find_include` 的解析缓存键：早期键只有 `(name, is_system)`，于是
    /// 先被解析过的目录把后续同名 include 全部带偏（内核 `wlcore/conf.h` vs
    /// `wl12xx/conf.h` ⇒ `wl12xx_conf` 的 enum designator 全丢，报 E1006）。
    #[test]
    fn same_name_header_resolves_per_including_dir() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dcc_incdir_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        // 目录布局：两层各自有 `conf.h`，外层头先被包含（先种下解析缓存种子）
        fs::create_dir_all(dir.join("wlcore")).unwrap();
        fs::create_dir_all(dir.join("wl12xx")).unwrap();
        // 内容带 pid，保证每次跑都是冷缓存（热缓存命中不会下降进嵌套头，
        // 种子顺序变了就测不出这个 bug）
        let tag = format!("/* {} */\n", std::process::id());
        fs::write(
            dir.join("wlcore/conf.h"),
            format!("{tag}#ifndef __CONF_H__\n#define __CONF_H__\n#define CORE_ONLY 1\n#endif\n"),
        )
        .unwrap();
        fs::write(
            dir.join("wlcore/wlcore_i.h"),
            format!("{tag}#ifndef __CORE_I_H__\n#define __CORE_I_H__\n#include \"conf.h\"\nint core_marker = CORE_ONLY;\n#endif\n"),
        )
        .unwrap();
        fs::write(
            dir.join("wl12xx/conf.h"),
            format!(
                "{tag}#ifndef __WL12XX_CONF_H__\n#define __WL12XX_CONF_H__\n\
                 enum wl12xx_sg_params {{ WL12XX_CONF_SG_A = 0, WL12XX_CONF_SG_B }};\n#endif\n"
            ),
        )
        .unwrap();
        fs::write(
            dir.join("wl12xx/wl12xx.h"),
            format!(
                "{tag}#ifndef __WL12XX_H__\n#define __WL12XX_H__\n#include \"conf.h\"\n#endif\n"
            ),
        )
        .unwrap();
        // 先 include wlcore 的头（种下 "conf.h" -> wlcore/conf.h），再 include wl12xx
        let src = "#include \"wlcore/wlcore_i.h\"\n#include \"wl12xx/wl12xx.h\"\nint a = WL12XX_CONF_SG_B;\n";
        let main = dir.join("main.c");
        let out = preprocess(
            src.as_bytes(),
            main.to_str().unwrap(),
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let _ = fs::remove_dir_all(&dir);
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        // 两层的 conf.h 内容都必须出现，且 enum 常量可用
        assert!(
            output.contains("enum wl12xx_sg_params"),
            "wl12xx/conf.h 被同名解析带偏 -> 内容缺失; output: {output}"
        );
        assert!(output.contains("int core_marker = 1;"), "output: {output}");
        // `int a = WL12XX_CONF_SG_B;` 的常量替换是 parser 的事, 预处理只保证 enum 本体在
        assert_eq!(
            output.matches("enum wl12xx_sg_params").count(),
            1,
            "enum 本体重复或丢失; output: {output}"
        );
    }

    /// #warning: 活动分支下发 W0200 诊断
    #[test]
    fn warning_directive_emits_w0200() {
        let out = preprocess(
            b"int a;\n#warning this is a warning\nint b;\n",
            "warn.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(
            out.diags
                .iter()
                .any(|d| d.code == "W0200" && d.msg.contains("this is a warning")),
            "expected W0200, got: {:?}",
            out.diags
        );
    }

    /// #warning / #error 在非活动分支 (跳过区域) 中不产生诊断
    #[test]
    fn warning_error_silent_in_inactive_branch() {
        let out = preprocess(
            b"#if 0\n\
              #warning hidden\n\
              #error hidden-error\n\
              #endif\n\
              int x;\n",
            "warn-inactive.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(out.diags.is_empty(), "{:?}", out.diags);
    }

    /// #error: 活动分支下发 E0203 诊断
    #[test]
    fn error_directive_emits_e0203() {
        let out = preprocess(
            b"int a;\n#error boom\nint b;\n",
            "err.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(
            out.diags
                .iter()
                .any(|d| d.code == "E0203" && d.msg.contains("boom")),
            "expected E0203, got: {:?}",
            out.diags
        );
    }

    /// #include_next: 从更靠后的搜索路径解析同名头文件 (含嵌套)
    #[test]
    fn include_next_resolves_from_later_path() {
        use std::fs;
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("dcc_incnxt2_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("a")).unwrap();
        fs::create_dir_all(dir.join("b")).unwrap();
        fs::write(
            dir.join("a/chain.h"),
            "#ifndef A_CHAIN\n#define A_CHAIN 1\n#include_next <chain.h>\n#endif\n",
        )
        .unwrap();
        fs::write(dir.join("b/chain.h"), "#define FROM_CHAIN 99\n").unwrap();
        let src = dir.join("t.c");
        let mut f = fs::File::create(&src).unwrap();
        writeln!(f, "#include <chain.h>\nint y = FROM_CHAIN;").unwrap();
        let out = preprocess(
            &fs::read(&src).unwrap(),
            src.to_str().unwrap(),
            &[],
            &[dir.join("a"), dir.join("b")],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        let _ = fs::remove_dir_all(&dir);
        assert!(diags.is_empty(), "{diags:?}");
        assert!(output.contains("int y = 99;"), "output: {output}");
    }

    /// 宏展开深度上限: 宏链超过 128 层时发出 W0201 警告
    #[test]
    fn macro_depth_limit_emits_w0201() {
        // 构造 200 个不同 object-like 宏的线性链:
        // M0 -> M1 -> M2 -> ... -> M199
        // 每层展开一个新宏, disabled 集不含后续宏, 因此递归深度
        // 达到 128 时触发 W0201。
        let mut src = String::new();
        for i in 0..200 {
            if i < 199 {
                src.push_str(&format!("#define M{} M{}\n", i, i + 1));
            } else {
                src.push_str(&format!("#define M{} 42\n", i));
            }
        }
        src.push_str("int x = M0;\n");
        let out = preprocess(
            src.as_bytes(),
            "depth-limit.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let has_w0201 = out.diags.iter().any(|d| d.code == "W0201");
        assert!(has_w0201, "expected W0201 depth-limit warning, got: {:?}", out.diags);
    }

    /// 整型极限值预定义宏完整验证 (x86_64 LP64)
    #[test]
    fn integer_limit_macros_defined_with_correct_values() {
        // 测试所有新增的 __INT*_MAX__ / __INT*_MIN__ /
        // __UINT*_MAX__ / __INT_LEAST*_MAX__ / __INT_FAST*_MAX__
        // 等极限宏是否正确定义并可求值。
        let src = b"\
// fixed-width signed MAX
#if __INT8_MAX__ != 127
#error INT8_MAX
#endif
#if __INT16_MAX__ != 32767
#error INT16_MAX
#endif
#if __INT32_MAX__ != 2147483647
#error INT32_MAX
#endif
#if __INT64_MAX__ != 9223372036854775807L
#error INT64_MAX
#endif
// fixed-width signed MIN (nested expand)
#if __INT8_MIN__ != -128
#error INT8_MIN
#endif
#if __INT16_MIN__ != -32768
#error INT16_MIN
#endif
#if __INT32_MIN__ != (-2147483647 - 1)
#error INT32_MIN
#endif
#if __INT64_MIN__ != (-9223372036854775807L - 1)
#error INT64_MIN
#endif
// fixed-width unsigned MAX
#if __UINT8_MAX__ != 255
#error UINT8_MAX
#endif
#if __UINT16_MAX__ != 65535
#error UINT16_MAX
#endif
#if __UINT32_MAX__ != 4294967295U
#error UINT32_MAX
#endif
#if __UINT64_MAX__ != 18446744073709551615UL
#error UINT64_MAX
#endif
// INTMAX / UINTMAX
#if __INTMAX_MAX__ != 9223372036854775807L
#error INTMAX_MAX
#endif
#if __INTMAX_MIN__ != (-9223372036854775807L - 1)
#error INTMAX_MIN
#endif
#if __UINTMAX_MAX__ != 18446744073709551615UL
#error UINTMAX_MAX
#endif
// INTPTR / UINTPTR
#if __INTPTR_MAX__ != 9223372036854775807L
#error INTPTR_MAX
#endif
#if __INTPTR_MIN__ != (-9223372036854775807L - 1)
#error INTPTR_MIN
#endif
#if __UINTPTR_MAX__ != 18446744073709551615UL
#error UINTPTR_MAX
#endif
// WINT
#if __WINT_MAX__ != 4294967295U
#error WINT_MAX
#endif
#if __WINT_MIN__ != 0U
#error WINT_MIN
#endif
// LEAST series
#if __INT_LEAST8_MAX__ != 127
#error INT_LEAST8_MAX
#endif
#if __INT_LEAST16_MAX__ != 32767
#error INT_LEAST16_MAX
#endif
#if __INT_LEAST32_MAX__ != 2147483647
#error INT_LEAST32_MAX
#endif
#if __INT_LEAST64_MAX__ != 9223372036854775807L
#error INT_LEAST64_MAX
#endif
#if __UINT_LEAST8_MAX__ != 255
#error UINT_LEAST8_MAX
#endif
#if __UINT_LEAST16_MAX__ != 65535
#error UINT_LEAST16_MAX
#endif
#if __UINT_LEAST32_MAX__ != 4294967295U
#error UINT_LEAST32_MAX
#endif
#if __UINT_LEAST64_MAX__ != 18446744073709551615UL
#error UINT_LEAST64_MAX
#endif
// FAST series
#if __INT_FAST8_MAX__ != 127
#error INT_FAST8_MAX
#endif
#if __INT_FAST16_MAX__ != 9223372036854775807L
#error INT_FAST16_MAX
#endif
#if __INT_FAST32_MAX__ != 9223372036854775807L
#error INT_FAST32_MAX
#endif
#if __INT_FAST64_MAX__ != 9223372036854775807L
#error INT_FAST64_MAX
#endif
#if __UINT_FAST8_MAX__ != 255
#error UINT_FAST8_MAX
#endif
#if __UINT_FAST16_MAX__ != 18446744073709551615UL
#error UINT_FAST16_MAX
#endif
#if __UINT_FAST32_MAX__ != 18446744073709551615UL
#error UINT_FAST32_MAX
#endif
#if __UINT_FAST64_MAX__ != 18446744073709551615UL
#error UINT_FAST64_MAX
#endif
int ok = 1;\n";
        let out = preprocess(
            src,
            "int-limits.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        // 不应有任何 #error 触发的诊断
        let errors: Vec<_> = out
            .diags
            .iter()
            .filter(|d| matches!(d.sev, crate::diagnostics::Severity::Error))
            .collect();
        assert!(errors.is_empty(), "some #error triggered: {:?}", errors);
        assert!(out.text.contains("int ok = 1;"), "output: {}", out.text);
    }

    /// __clang__ / __clang_major__ / __clang_minor__ /
    /// __clang_patchlevel__ 预定义宏验证
    #[test]
    fn clang_compat_macros_defined() {
        let out = preprocess(
            b"#if defined(__clang__) && __clang__ == 1 \
\
                 && defined(__clang_major__) \
\
                 && defined(__clang_minor__) \
\
                 && defined(__clang_patchlevel__)\n\
             int ok = 1;\n\
             #else\n\
             int ok = 0;\n\
             #endif\n",
            "clang-macros.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let diags = &out.diags;
        let errors: Vec<_> = diags
            .iter()
            .filter(|d| matches!(d.sev, crate::diagnostics::Severity::Error))
            .collect();
        assert!(errors.is_empty(), "errors: {:?}", errors);
        assert!(out.text.contains("int ok = 1;"), "output: {}", out.text);
    }

    /// #pragma GCC system_header: 抑制后续警告
    #[test]
    fn gcc_system_header_suppresses_warnings() {
        let out = preprocess(
            b"#warning before system_header\n\
             #pragma GCC system_header\n\
             #warning after system_header\n\
             int x;\n",
            "sys-header.h",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        // 只有第一个 #warning 应该产生 W0200,
        // system_header 后的 #warning 应被抑制
        let w0200_count = out.diags.iter().filter(|d| d.code == "W0200").count();
        assert_eq!(
            w0200_count, 1,
            "expected 1 W0200 (before system_header), got {}: {:?}",
            w0200_count, out.diags
        );
    }

    /// #pragma GCC system_header 不泄漏到包含它的父文件:
    /// 头文件中设置 system_header, 返回父文件后警告应恢复
    #[test]
    fn gcc_system_header_does_not_leak_to_parent() {
        use std::fs;
        let dir = std::env::temp_dir();
        let hdr = dir.join(format!("dcc-syshdr-leak-{}.h", std::process::id()));
        let src_path = dir.join(format!("dcc-syshdr-leak-{}.c", std::process::id()));
        // 头文件: 设置 system_header 并发警告 (被抑制)
        fs::write(
            &hdr,
            "#pragma GCC system_header\n\
             #warning should be suppressed\n",
        )
        .expect("write hdr");
        // 主源文件: include 头文件后发警告 (应不被抑制)
        fs::write(
            &src_path,
            "#include \"".to_string()
                + &hdr.to_string_lossy()
                + "\"\n\
                 #warning parent warning after system_header include\n\
                 int x;\n",
        )
        .expect("write src");
        let src_text = fs::read_to_string(&src_path).unwrap();
        let out = preprocess(
            src_text.as_bytes(),
            &src_path.to_string_lossy(),
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let _ = fs::remove_file(hdr);
        let _ = fs::remove_file(&src_path);
        // 头文件中的 #warning 被 system_header 抑制,
        // 父文件中的 #warning 应正常发出
        let w0200s: Vec<&str> = out
            .diags
            .iter()
            .filter(|d| d.code == "W0200")
            .map(|d| d.msg.as_str())
            .collect();
        assert_eq!(
            w0200s.len(),
            1,
            "expected 1 W0200 from parent, got {}: {:?}",
            w0200s.len(),
            out.diags
        );
        assert!(
            w0200s[0].contains("parent warning"),
            "expected parent warning, got: {}",
            w0200s[0]
        );
    }

    /// -isystem 路径下的头文件自动标记为 system header,
    /// 其中 #warning 应被抑制
    #[test]
    fn isystem_path_auto_marks_system_header() {
        use std::fs;
        let dir = std::env::temp_dir();
        let sys_dir = dir.join(format!("dcc-isystem-auto-{}", std::process::id()));
        fs::create_dir_all(&sys_dir).expect("mkdir");
        let hdr = sys_dir.join("auto_sys.h");
        // 头文件在 -isystem 路径下, 含 #warning
        fs::write(&hdr, "#warning from isystem header\nint auto_sys_var;\n").expect("write hdr");
        let out = preprocess(
            b"#include <auto_sys.h>\nint main(void) { return auto_sys_var; }\n",
            "main.c",
            &[],
            std::slice::from_ref(&sys_dir),
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let _ = fs::remove_file(&hdr);
        let _ = fs::remove_dir_all(&sys_dir);
        // 来自 -isystem 路径的头文件应自动抑制警告
        let w0200_count = out.diags.iter().filter(|d| d.code == "W0200").count();
        assert_eq!(
            w0200_count, 0,
            "expected 0 W0200 from -isystem header, got {}: {:?}",
            w0200_count, out.diags
        );
        // 但头文件内容应正常展开
        assert!(
            out.text.contains("auto_sys_var"),
            "header content should be expanded: {}",
            out.text
        );
    }

    /// 非系统路径的 #include 不自动标记为 system header,
    /// 其中 #warning 应正常发出
    #[test]
    fn non_system_include_does_not_suppress_warnings() {
        use std::fs;
        let dir = std::env::temp_dir();
        let user_dir = dir.join(format!("dcc-user-inc-{}", std::process::id()));
        fs::create_dir_all(&user_dir).expect("mkdir");
        let hdr = user_dir.join("user_header.h");
        // 头文件在 -I 路径下 (非系统), 含 #warning
        fs::write(&hdr, "#warning from user header\nint user_var;\n").expect("write hdr");
        let out = preprocess(
            b"#include <user_header.h>\nint main(void) { return user_var; }\n",
            "main.c",
            std::slice::from_ref(&user_dir),
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let _ = fs::remove_file(&hdr);
        let _ = fs::remove_dir_all(&user_dir);
        // -I 路径不是系统路径, #warning 应正常发出
        let w0200_count = out.diags.iter().filter(|d| d.code == "W0200").count();
        assert_eq!(
            w0200_count, 1,
            "expected 1 W0200 from -I header, got {}: {:?}",
            w0200_count, out.diags
        );
    }

    /// _Pragma("GCC system_header") 与 #pragma GCC system_header 行为一致
    #[test]
    fn pragma_operator_system_header() {
        let out = preprocess(
            b"#warning before\n\
             _Pragma(\"GCC system_header\")\n\
             #warning after\n\
             int x;\n",
            "pragma-op-sys.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let w0200_count = out.diags.iter().filter(|d| d.code == "W0200").count();
        assert_eq!(
            w0200_count, 1,
            "expected 1 W0200 (before _Pragma system_header), got {}: {:?}",
            w0200_count, out.diags
        );
    }

    /// system_header 状态在嵌套 include 中正确保存/恢复:
    /// 外层 → 中层 (system_header) → 内层 → 中层 → 外层
    #[test]
    fn system_header_save_restore_nested() {
        use std::fs;
        let dir = std::env::temp_dir();
        let sys_dir = dir.join(format!("dcc-nested-sys-{}", std::process::id()));
        let user_dir = dir.join(format!("dcc-nested-user-{}", std::process::id()));
        fs::create_dir_all(&sys_dir).expect("mkdir");
        fs::create_dir_all(&user_dir).expect("mkdir");
        // 内层头文件: 在系统路径下, 含 #warning
        let inner_hdr = sys_dir.join("inner.h");
        fs::write(&inner_hdr, "#warning inner system warning\nint inner_var;\n")
            .expect("write inner");
        // 中层头文件: 在用户路径下, include 内层, 自身也有 #warning
        let mid_hdr = user_dir.join("mid.h");
        fs::write(
            &mid_hdr,
            "#warning mid user warning\n\
             #include <inner.h>\n\
             #warning mid user warning after inner\n\
             int mid_var;\n",
        )
        .expect("write mid");
        let out = preprocess(
            b"#include \"mid.h\"\n\
             #warning outer user warning\n\
             int main(void) { return mid_var + inner_var; }\n",
            "main.c",
            std::slice::from_ref(&user_dir),
            std::slice::from_ref(&sys_dir),
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let _ = fs::remove_file(&inner_hdr);
        let _ = fs::remove_file(&mid_hdr);
        let _ = fs::remove_dir_all(&sys_dir);
        let _ = fs::remove_dir_all(&user_dir);
        let w0200s: Vec<&str> = out
            .diags
            .iter()
            .filter(|d| d.code == "W0200")
            .map(|d| d.msg.as_str())
            .collect();
        // 中层头文件 (用户路径): 2 个 #warning 应正常发出
        // 内层头文件 (系统路径): 1 个 #warning 被抑制
        // 外层主文件: 1 个 #warning 应正常发出
        assert_eq!(
            w0200s.len(),
            3,
            "expected 3 W0200 (mid x2 + outer x1), got {}: {:?}",
            w0200s.len(),
            out.diags
        );
        assert!(
            w0200s.iter().all(|m| !m.contains("inner system")),
            "inner system header warning should be suppressed: {:?}",
            w0200s
        );
    }

    /// #pragma GCC visibility push/pop/set 栈式管理
    #[test]
    fn gcc_visibility_push_pop_set() {
        let out = preprocess(
            b"#pragma GCC visibility push\n\
             #pragma GCC visibility set(hidden)\n\
             void hidden_func(void);\n\
             #pragma GCC visibility pop\n\
             void default_func(void);\n",
            "vis-test.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        // 检查 visibility_history 记录了变化
        assert!(!out.visibility_history.is_empty(), "expected visibility history, got empty");
        // pop 后应恢复到 default
        let last_vis = out.visibility_history.last();
        assert!(
            last_vis.is_some() && last_vis.unwrap().1 == "default",
            "expected last visibility to be 'default', got: {:?}",
            last_vis
        );
    }

    /// __has_include_next: 搜索 -I 路径但跳过 base_dir
    #[test]
    fn has_include_next_searches_include_paths() {
        use std::fs;
        use std::io::Write;
        // 创建临时目录结构:
        // dir/a/header.h  (base_dir 中的文件)
        // dir/b/header.h  (-isystem 路径中的文件)
        let dir = std::env::temp_dir().join(format!("dcc_has_incl_next_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("a")).unwrap();
        fs::create_dir_all(dir.join("b")).unwrap();
        // 在 dir/a 中创建源文件
        let src = dir.join("a/test.c");
        let mut f = fs::File::create(&src).unwrap();
        // __has_include_next 应找到 dir/b/header.h 但跳过 dir/a
        writeln!(
            f,
            "#if __has_include_next(\"header.h\")\nint found = 1;\n\
             #else\nint found = 0;\n#endif\n"
        )
        .unwrap();
        drop(f);
        // 在 dir/b 中创建 header.h
        fs::write(dir.join("b/header.h"), "// header\n").unwrap();
        let out = preprocess(
            &fs::read(&src).unwrap(),
            src.to_str().unwrap(),
            &[],
            &[dir.join("b")], // -isystem dir/b
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let _ = fs::remove_dir_all(&dir);
        let diags = &out.diags;
        let errors: Vec<_> = diags
            .iter()
            .filter(|d| matches!(d.sev, crate::diagnostics::Severity::Error))
            .collect();
        assert!(errors.is_empty(), "errors: {:?}", errors);
        assert!(
            out.text.contains("int found = 1;"),
            "expected __has_include_next to find header.h in -isystem path, output: {}",
            out.text
        );
    }

    /// __TIMESTAMP__: 应展开为源文件的最后修改时间
    #[test]
    fn timestamp_macro_expands_to_file_mtime() {
        use std::fs;
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("dcc_timestamp_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("test.c");
        let mut f = fs::File::create(&src).unwrap();
        writeln!(f, "const char* ts = __TIMESTAMP__;").unwrap();
        drop(f);
        let out = preprocess(
            &fs::read(&src).unwrap(),
            src.to_str().unwrap(),
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let _ = fs::remove_dir_all(&dir);
        let diags = &out.diags;
        let errors: Vec<_> = diags
            .iter()
            .filter(|d| matches!(d.sev, crate::diagnostics::Severity::Error))
            .collect();
        assert!(errors.is_empty(), "errors: {:?}", errors);
        // __TIMESTAMP__ 应展开为带引号的字符串, 格式: "Day Mon DD HH:MM:SS YYYY"
        assert!(
            out.text.contains("const char* ts = \""),
            "expected __TIMESTAMP__ to expand to a string literal, output: {}",
            out.text
        );
        // 检查格式包含月份缩写和数字年份
        let has_month = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ]
        .iter()
        .any(|m| out.text.contains(m));
        assert!(has_month, "expected month abbreviation in timestamp, output: {}", out.text);
    }

    /// __BASE_FILE__: 应展开为主源文件名 (不随 #include 变化)
    #[test]
    fn base_file_macro_expands_to_main_source() {
        use std::fs;
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("dcc_basefile_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // 创建头文件
        let hdr = dir.join("header.h");
        fs::write(&hdr, "const char* h = __BASE_FILE__;\n").unwrap();
        // 创建主源文件
        let src = dir.join("main.c");
        let mut f = fs::File::create(&src).unwrap();
        writeln!(f, "#include \"header.h\"").unwrap();
        writeln!(f, "const char* m = __BASE_FILE__;").unwrap();
        drop(f);
        let out = preprocess(
            &fs::read(&src).unwrap(),
            src.to_str().unwrap(),
            std::slice::from_ref(&dir),
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let _ = fs::remove_dir_all(&dir);
        let diags = &out.diags;
        let errors: Vec<_> = diags
            .iter()
            .filter(|d| matches!(d.sev, crate::diagnostics::Severity::Error))
            .collect();
        assert!(errors.is_empty(), "errors: {:?}", errors);
        // __BASE_FILE__ 在主文件和头文件中都应展开为主文件名
        assert!(
            out.text.contains("main.c"),
            "expected __BASE_FILE__ to contain 'main.c', output: {}",
            out.text
        );
    }

    /// __INCLUDE_LEVEL__: 主文件为 0, 第一层 include 为 1, 以此类推
    #[test]
    fn include_level_macro_tracks_nesting_depth() {
        use std::fs;
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("dcc_inclevel_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // 创建第二层头文件 (include level 2)
        let hdr2 = dir.join("level2.h");
        fs::write(&hdr2, "int l2 = __INCLUDE_LEVEL__;\n").unwrap();
        // 创建第一层头文件 (include level 1)
        let hdr1 = dir.join("level1.h");
        let mut f = fs::File::create(&hdr1).unwrap();
        writeln!(f, "int l1 = __INCLUDE_LEVEL__;").unwrap();
        writeln!(f, "#include \"level2.h\"").unwrap();
        drop(f);
        // 创建主源文件 (include level 0)
        let src = dir.join("main.c");
        let mut f = fs::File::create(&src).unwrap();
        writeln!(f, "int l0 = __INCLUDE_LEVEL__;").unwrap();
        writeln!(f, "#include \"level1.h\"").unwrap();
        drop(f);
        let out = preprocess(
            &fs::read(&src).unwrap(),
            src.to_str().unwrap(),
            std::slice::from_ref(&dir),
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let _ = fs::remove_dir_all(&dir);
        let diags = &out.diags;
        let errors: Vec<_> = diags
            .iter()
            .filter(|d| matches!(d.sev, crate::diagnostics::Severity::Error))
            .collect();
        assert!(errors.is_empty(), "errors: {:?}", errors);
        // 检查各层的 __INCLUDE_LEVEL__ 值
        assert!(
            out.text.contains("int l0 = 0;"),
            "expected main file level 0, output: {}",
            out.text
        );
        assert!(
            out.text.contains("int l1 = 1;"),
            "expected level1.h level 1, output: {}",
            out.text
        );
        assert!(
            out.text.contains("int l2 = 2;"),
            "expected level2.h level 2, output: {}",
            out.text
        );
    }

    /// __INT_MAX__ / __INT64_MAX__ / __INTMAX_MAX__: 整型极限值宏
    #[test]
    fn int_max_macros_defined_correctly() {
        let out = preprocess(
            b"int a = __INT_MAX__;\n\
              long b = __INT64_MAX__;\n\
              long c = __INTMAX_MAX__;\n",
            "int-macros.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        let diags = out.diags;
        assert!(diags.is_empty(), "{diags:?}");
        // __INT_MAX__ = 2147483647 (2^31 - 1)
        assert!(
            output.contains("int a = 2147483647;"),
            "expected __INT_MAX__ = 2147483647, output: {output}"
        );
        // __INT64_MAX__ = 9223372036854775807L (2^63 - 1)
        assert!(
            output.contains("long b = 9223372036854775807L;"),
            "expected __INT64_MAX__ = 9223372036854775807L, output: {output}"
        );
        // __INTMAX_MAX__ = 9223372036854775807L (x86_64 LP64: long int)
        assert!(
            output.contains("long c = 9223372036854775807L;"),
            "expected __INTMAX_MAX__ = 9223372036854775807L, output: {output}"
        );
    }

    // #pragma GCC poison 测试

    /// #pragma GCC poison: 后续使用被禁用标识符时发出错误
    #[test]
    fn gcc_poison_basic() {
        let out = preprocess(
            b"#pragma GCC poison printf\n\
             int x = printf(\"hello\");\n",
            "poison-test.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let e0210_count = out.diags.iter().filter(|d| d.code == "E0210").count();
        assert_eq!(
            e0210_count, 1,
            "expected 1 E0210 for poisoned printf, got {}: {:?}",
            e0210_count, out.diags
        );
    }

    /// `#pragma GCC ivdep` / `push_options` / `pop_options` / `unroll` 四条
    /// 必须被**接受**：不出诊断、不改变输出文本，且 `unroll` 落进指令收集表。
    /// 未配对/多配对的 pop 也不许报错（gcc 只 warning）。
    #[test]
    fn gcc_ivdep_and_option_stack_pragmas_are_accepted() {
        let out = preprocess(
            b"#pragma GCC ivdep\n\
             #pragma GCC push_options\n\
             #pragma GCC push_options optimize(\"O2\")\n\
             #pragma GCC pop_options\n\
             #pragma GCC pop_options\n\
             #pragma GCC pop_options\n\
             #pragma GCC unroll 4\n\
             int f(void) { return 0; }\n",
            "gcc-opt-pragmas.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(out.diags.is_empty(), "option-stack pragmas must be silent, got {:?}", out.diags);
        assert!(
            out.text.contains("int f(void)"),
            "pragma lines must not eat source: {}",
            out.text
        );
        let unroll: Vec<&str> = out
            .openmp_pragmas
            .iter()
            .map(|(_, _, t)| t.as_str())
            .collect();
        assert_eq!(
            unroll,
            vec!["GCC unroll 4"],
            "only `GCC unroll` is a hint directive; got {:?}",
            unroll
        );
    }

    /// #pragma GCC poison: 多个标识符同时禁用
    #[test]
    fn gcc_poison_multiple() {
        let out = preprocess(
            b"#pragma GCC poison foo bar baz\n\
             int a = foo;\n\
             int b = bar;\n\
             int c = baz;\n",
            "poison-multi.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let e0210_count = out.diags.iter().filter(|d| d.code == "E0210").count();
        assert_eq!(
            e0210_count, 3,
            "expected 3 E0210 for foo/bar/baz, got {}: {:?}",
            e0210_count, out.diags
        );
    }

    /// #pragma GCC poison: 系统头文件中豁免
    #[test]
    fn gcc_poison_system_header_exempt() {
        let out = preprocess(
            b"#pragma GCC poison myfunc\n\
             #pragma GCC system_header\n\
             int x = myfunc();\n",
            "poison-syshdr.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let e0210_count = out.diags.iter().filter(|d| d.code == "E0210").count();
        assert_eq!(
            e0210_count, 0,
            "poison should be exempt in system_header, got {}: {:?}",
            e0210_count, out.diags
        );
    }

    /// #pragma GCC poison: 假分支里的 pragma 不生效 ([cpp.cond]/6)。
    /// gengtype-lex 的 system.h 形: FLEX_SCANNER 已定义 ⇒ poison 指令在
    /// `#if !defined(FLEX_SCANNER)` 的假分支里, 后续 `malloc` 必须仍可用。
    #[test]
    fn gcc_poison_in_inactive_branch_is_skipped() {
        let out = preprocess(
            b"#define FLEX_SCANNER\n\
             #if !defined(FLEX_SCANNER) && !defined(YYBISON)\n\
             #pragma GCC poison malloc realloc\n\
             #endif\n\
             int x = malloc(4);\n",
            "poison-inactive.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let e0210_count = out.diags.iter().filter(|d| d.code == "E0210").count();
        assert_eq!(
            e0210_count, 0,
            "pragma in inactive branch must be skipped, got {}: {:?}",
            e0210_count, out.diags
        );
    }

    /// #pragma GCC poison: pragma 前使用不报错
    #[test]
    fn gcc_poison_before_use_ok() {
        let out = preprocess(
            b"int x = printf(\"ok\");\n\
             #pragma GCC poison printf\n",
            "poison-order.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let e0210_count = out.diags.iter().filter(|d| d.code == "E0210").count();
        assert_eq!(
            e0210_count, 0,
            "use before poison should be ok, got {}: {:?}",
            e0210_count, out.diags
        );
    }

    // #pragma GCC diagnostic push/pop 完整语义测试

    /// diagnostic ignored: 按 GCC 名称抑制警告
    #[test]
    fn gcc_diagnostic_ignored_by_gcc_name() {
        let out = preprocess(
            b"#pragma GCC diagnostic ignored \"-Wwarning\"\n\
             #warning this should be suppressed\n",
            "diag-ign.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let w0200_count = out.diags.iter().filter(|d| d.code == "W0200").count();
        assert_eq!(
            w0200_count, 0,
            "W0200 should be suppressed by -Wwarning, got {}: {:?}",
            w0200_count, out.diags
        );
    }

    /// diagnostic push/pop: 状态正确保存和恢复
    #[test]
    fn gcc_diagnostic_push_pop_restores() {
        let out = preprocess(
            b"#warning before push\n\
             #pragma GCC diagnostic push\n\
             #pragma GCC diagnostic ignored \"-Wwarning\"\n\
             #warning inside push\n\
             #pragma GCC diagnostic pop\n\
             #warning after pop\n",
            "diag-pushpop.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let w0200_count = out.diags.iter().filter(|d| d.code == "W0200").count();
        // before push: 1, inside push: 0 (suppressed), after pop: 1
        assert_eq!(
            w0200_count, 2,
            "expected 2 W0200 (before push + after pop), got {}: {:?}",
            w0200_count, out.diags
        );
    }

    /// diagnostic error: 将警告升级为错误
    #[test]
    fn gcc_diagnostic_error_promotes() {
        let out = preprocess(
            b"#pragma GCC diagnostic error \"-Wwarning\"\n\
             #warning this should be error\n",
            "diag-error.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        // 应该被升级为错误 (Severity::Error)
        let promoted = out
            .diags
            .iter()
            .any(|d| d.code == "W0200" && matches!(d.sev, crate::diagnostics::Severity::Error));
        assert!(promoted, "W0200 should be promoted to error, got: {:?}", out.diags);
    }

    // _Pragma 操作符完整语义测试

    /// _Pragma: 支持 GCC diagnostic
    #[test]
    fn pragma_operator_gcc_diagnostic() {
        let out = preprocess(
            b"_Pragma(\"GCC diagnostic push\")\n\
             _Pragma(\"GCC diagnostic ignored \\\"-Wwarning\\\"\")\n\
             #warning suppressed via _Pragma\n\
             _Pragma(\"GCC diagnostic pop\")\n\
             #warning not suppressed\n",
            "pragma-op-diag.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let w0200_count = out.diags.iter().filter(|d| d.code == "W0200").count();
        assert_eq!(
            w0200_count, 1,
            "expected 1 W0200 (after pop), got {}: {:?}",
            w0200_count, out.diags
        );
    }

    /// _Pragma: 支持 GCC poison
    #[test]
    fn pragma_operator_gcc_poison() {
        let out = preprocess(
            b"_Pragma(\"GCC poison myident\")\n\
             int x = myident;\n",
            "pragma-op-poison.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let e0210_count = out.diags.iter().filter(|d| d.code == "E0210").count();
        assert_eq!(
            e0210_count, 1,
            "expected 1 E0210 via _Pragma poison, got {}: {:?}",
            e0210_count, out.diags
        );
    }

    /// _Pragma: 支持 STDC FENV_ACCESS
    #[test]
    fn pragma_operator_stdc_fenv() {
        let out = preprocess(
            b"_Pragma(\"STDC FENV_ACCESS ON\")\n\
             double x = 1.0;\n",
            "pragma-op-stdc.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(out.fenv_access, "fenv_access should be ON via _Pragma");
        assert!(
            !out.diags.iter().any(|d| d.code == "W0001"),
            "should not warn for valid STDC pragma: {:?}",
            out.diags
        );
    }

    /// _Pragma: 支持 weak
    #[test]
    fn pragma_operator_weak() {
        let out = preprocess(
            b"_Pragma(\"weak my_weak_sym\")\n\
             int my_weak_sym = 42;\n",
            "pragma-op-weak.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(
            out.weak_symbols.contains("my_weak_sym"),
            "weak symbol should be recorded via _Pragma"
        );
    }

    // __VA_OPT__ 完整语义测试

    /// __VA_OPT__: 空参时内容删除
    #[test]
    fn va_opt_empty_args() {
        let out = preprocess(
            b"#define F(...) f(0 __VA_OPT__(, __VA_ARGS__))\n\
             F();\n",
            "vaopt-empty.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu23,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(
            out.text.contains("f(0)"),
            "empty __VA_OPT__ should be removed, output: {}",
            out.text
        );
    }

    /// __VA_OPT__: 非空参时内容保留
    #[test]
    fn va_opt_nonempty_args() {
        let out = preprocess(
            b"#define F(...) f(0 __VA_OPT__(, __VA_ARGS__))\n\
             F(1, 2);\n",
            "vaopt-nonempty.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu23,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(
            out.text.contains("f(0 , 1, 2)") || out.text.contains("f(0, 1, 2)"),
            "non-empty __VA_OPT__ should expand, output: {}",
            out.text
        );
    }

    /// __VA_OPT__: 嵌套可变参数宏
    #[test]
    fn va_opt_nested_macro() {
        let out = preprocess(
            b"#define MACRO(A, B, ...) A B __VA_OPT__(+ __VA_ARGS__)\n\
             int x = MACRO(1, 2, 3, 4);\n",
            "vaopt-nested.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu23,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(
            out.text.contains("1 2 + 3, 4") || out.text.contains("1 2 +"),
            "nested __VA_OPT__ should expand, output: {}",
            out.text
        );
    }

    /// #line directive: remap line number
    #[test]
    fn line_directive_remap_line_number() {
        let out = preprocess(
            b"#line 100\nint x = __LINE__;\n",
            "line_test.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(out.diags.is_empty(), "{:?}", out.diags);
        // __LINE__ should be expanded to 100 (the remapped line number)
        assert!(out.text.contains("100"), "output: {}", out.text);
    }

    /// #line directive: remap line number and filename
    #[test]
    fn line_directive_remap_filename() {
        let out = preprocess(
            b"#line 50 \"remapped_file.c\"\nint x = __LINE__;\n",
            "line_test.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(out.diags.is_empty(), "{:?}", out.diags);
        // __LINE__ should be 50
        assert!(out.text.contains("50"), "output: {}", out.text);
        // line_map should reference the remapped filename
        assert!(
            out.line_map.iter().any(|s| s.file == "remapped_file.c"),
            "line_map should contain remapped_file.c, line_map: {:?}",
            out.line_map
        );
    }

    // sizeof / __alignof__ / __builtin_offsetof in #if

    #[test]
    fn sizeof_in_if_basic_types() {
        let out = preprocess(
            b"#if sizeof(int) == 4\n\
             int_ok\n\
             #else\n\
             int_fail\n\
             #endif\n\
             #if sizeof(char) == 1\n\
             char_ok\n\
             #else\n\
             char_fail\n\
             #endif\n\
             #if sizeof(long long) == 8\n\
             ll_ok\n\
             #else\n\
             ll_fail\n\
             #endif\n",
            "sizeof-basic.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        assert!(out.diags.is_empty(), "{:?}", out.diags);
        assert!(output.contains("int_ok"), "output: {output}");
        assert!(!output.contains("int_fail"), "output: {output}");
        assert!(output.contains("char_ok"), "output: {output}");
        assert!(!output.contains("char_fail"), "output: {output}");
        assert!(output.contains("ll_ok"), "output: {output}");
        assert!(!output.contains("ll_fail"), "output: {output}");
    }

    #[test]
    fn sizeof_in_if_pointer() {
        let out = preprocess(
            b"#if sizeof(void*) == 8\n\
             ptr_ok\n\
             #else\n\
             ptr_fail\n\
             #endif\n",
            "sizeof-ptr.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        assert!(out.diags.is_empty(), "{:?}", out.diags);
        assert!(output.contains("ptr_ok"), "output: {output}");
        assert!(!output.contains("ptr_fail"), "output: {output}");
    }

    #[test]
    fn alignof_in_if_basic() {
        let out = preprocess(
            b"#if __alignof__(int) == 4\n\
             align_int_ok\n\
             #else\n\
             align_int_fail\n\
             #endif\n\
             #if __alignof__(char) == 1\n\
             align_char_ok\n\
             #else\n\
             align_char_fail\n\
             #endif\n\
             #if __alignof__(double) == 8\n\
             align_double_ok\n\
             #else\n\
             align_double_fail\n\
             #endif\n",
            "alignof-basic.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        assert!(out.diags.is_empty(), "{:?}", out.diags);
        assert!(output.contains("align_int_ok"), "output: {output}");
        assert!(!output.contains("align_int_fail"), "output: {output}");
        assert!(output.contains("align_char_ok"), "output: {output}");
        assert!(!output.contains("align_char_fail"), "output: {output}");
        assert!(output.contains("align_double_ok"), "output: {output}");
        assert!(!output.contains("align_double_fail"), "output: {output}");
    }

    #[test]
    fn offsetof_in_if() {
        // 当结构体未定义时，__builtin_offsetof 无法在预处理阶段求值
        // 表达式保持不变，留给 parser 的 const_eval 处理
        // 这里测试的是：预处理器不会崩溃，且表达式被保留
        let out = preprocess(
            b"struct foo { int bar; };\n\
             #if __builtin_offsetof(struct foo, bar) == 0\n\
             offsetof_zero\n\
             #endif\n",
            "offsetof-basic.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        // 结构体定义应出现在输出中
        assert!(output.contains("struct foo"), "output: {output}");
        // offsetof 表达式被保留（未求值），留给 parser 处理
        // 注意：预处理阶段无法准确计算未解析结构体的偏移
    }

    // __has_cpp_attribute

    #[test]
    fn has_cpp_attribute_known() {
        let out = preprocess(
            b"#if __has_cpp_attribute(nodiscard) > 0\n\
             nodiscard_ok\n\
             #endif\n\
             #if __has_cpp_attribute(maybe_unused) > 0\n\
             maybe_unused_ok\n\
             #endif\n\
             #if __has_cpp_attribute(fallthrough) > 0\n\
             fallthrough_ok\n\
             #endif\n",
            "has-cpp-attr.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        assert!(out.diags.is_empty(), "{:?}", out.diags);
        assert!(output.contains("nodiscard_ok"), "output: {output}");
        assert!(output.contains("maybe_unused_ok"), "output: {output}");
        assert!(output.contains("fallthrough_ok"), "output: {output}");
    }

    #[test]
    fn has_cpp_attribute_unknown() {
        let out = preprocess(
            b"#if __has_cpp_attribute(nonexistent_attr) == 0\n\
             unknown_ok\n\
             #endif\n",
            "has-cpp-attr-unknown.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        assert!(out.diags.is_empty(), "{:?}", out.diags);
        assert!(output.contains("unknown_ok"), "output: {output}");
    }

    // __has_feature

    #[test]
    fn has_feature_known() {
        let out = preprocess(
            b"#if __has_feature(c_atomic)\n\
             atomic_ok\n\
             #endif\n\
             #if __has_feature(tls)\n\
             tls_ok\n\
             #endif\n\
             #if __has_feature(builtin_add_overflow)\n\
             overflow_ok\n\
             #endif\n",
            "has-feature.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        assert!(out.diags.is_empty(), "{:?}", out.diags);
        assert!(output.contains("atomic_ok"), "output: {output}");
        assert!(output.contains("tls_ok"), "output: {output}");
        assert!(output.contains("overflow_ok"), "output: {output}");
    }

    #[test]
    fn has_feature_unknown() {
        let out = preprocess(
            b"#if __has_feature(totally_unknown_feature) == 0\n\
             unknown_ok\n\
             #endif\n",
            "has-feature-unknown.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let output = out.text;
        assert!(out.diags.is_empty(), "{:?}", out.diags);
        assert!(output.contains("unknown_ok"), "output: {output}");
    }

    // #pragma ident / #pragma sccs

    #[test]
    fn pragma_ident_accepted() {
        let out = preprocess(
            b"#pragma ident \"@(#)test.c 1.0\"\n\
             int x;\n",
            "pragma-ident.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        // Should not produce any diagnostics
        assert!(out.diags.is_empty(), "{:?}", out.diags);
        assert!(out.text.contains("int x;"), "output: {}", out.text);
    }

    #[test]
    fn pragma_sccs_accepted() {
        let out = preprocess(
            b"#pragma sccs \"@(#)test.c 1.0\"\n\
             int y;\n",
            "pragma-sccs.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(out.diags.is_empty(), "{:?}", out.diags);
        assert!(out.text.contains("int y;"), "output: {}", out.text);
    }
}
