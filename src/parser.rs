// src/parser.rs - 语法分析
// 解析器把 token 流构造成 AST。
// 递归下降 + Pratt 表达式解析。

use crate::ast::*;
use crate::const_eval::{self, ConstEvalError};
use crate::diagnostics::{Diagnostic, Span};
use crate::tokens::{strip_int_suffix, Lexer, Tok, TokKind};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// 解析后的 GNU 属性
#[derive(Default, Clone)]
struct ParsedAttrs {
    section: Option<String>,
    alignment: Option<usize>,
    is_weak: bool,
    visibility: Option<String>,
    is_unused: bool,
    is_cold: bool,
    is_hot: bool,
    is_noinline: bool,
    is_always_inline: bool,
    is_noreturn: bool,
    register_name: Option<String>,
    cleanup_fn: Option<String>,
    is_constructor: bool,
    is_destructor: bool,
    alias_name: Option<String>,
    format_kind: Option<String>,
    format_string_idx: Option<u32>,
    format_first_arg: Option<u32>,
    /// __attribute__((no_sanitize("address"|"undefined"|"thread"|"kernel-address")))
    no_sanitize: Vec<String>,
    /// __attribute__((target_clones("default,avx2,...")))
    target_clones: Vec<String>,
    /// __attribute__((copy("fn")))
    copy_fn: Option<String>,
    /// __attribute__((returns_nonnull))
    returns_nonnull: bool,
    /// None 表示没有该属性；Some(empty) 表示所有指针形参都非空。
    nonnull_params: Option<Vec<usize>>,
    /// __attribute__((constructor(N))) / __attribute__((destructor(N)))
    ctor_priority: Option<u16>,
    dtor_priority: Option<u16>,
    /// __attribute__((retain))
    is_retain: bool,
    /// __attribute__((used))
    is_used: bool,
    /// __attribute__((flatten))
    is_flatten: bool,
    /// __attribute__((error("msg")))
    error_msg: Option<String>,
    /// __attribute__((warning("msg")))
    warning_msg: Option<String>,
    /// __attribute__((deprecated("msg")))
    deprecated_msg: Option<String>,
    /// __attribute__((ifunc("resolver")))
    ifunc_resolver: Option<String>,
    /// __attribute__((asm_output("template"))) - GCC15 提案
    /// 指定函数返回值的 asm 输出模板 (目前仅解析存储, 无 codegen 影响)
    asm_output_template: Option<String>,
    /// __attribute__((vector_size(N)))
    vector_size: Option<usize>,
    /// CUDA/HIP 函数限定符: __global__ / __device__ / __host__
    /// (仅 -fcuda / -fhip 时解析为限定符, 否则是普通标识符)
    is_global: bool,
    is_device: bool,
    is_host: bool,
    /// __attribute__((naked)): 不生成 prologue/epilogue
    is_naked: bool,
    /// __attribute__((may_alias)): 类型属性，指示该类型的指针可以别名任何其他类型
    /// 禁用基于类型的别名分析 (TBAA)。内核中 __bitwise 类型（如 __le32、__be32）
    /// 依赖此属性进行安全的类型双关。
    may_alias: bool,
    /// __attribute__((packed/__packed__))
    is_packed: bool,
    /// __attribute__((tls_model("model")))
    /// TLS 访问模型: "global-dynamic", "local-dynamic", "initial-exec", "local-exec"
    tls_model: Option<String>,
    /// __asm__("label"): GNU asm 标签, 覆盖 ELF 符号名
    asm_label: Option<String>,
    /// C23 constexpr: 变量必须常量初始化, 函数等价 inline + always_inline
    is_constexpr: bool,
    /// __attribute__((pure)): 函数无副作用, 结果仅依赖参数和/或全局变量
    is_pure: bool,
    /// __attribute__((const)): 函数结果仅依赖参数, 不读全局内存
    is_const_attr: bool,
    /// __attribute__((returns_twice)): 函数可能多次返回 (如 setjmp)
    returns_twice: bool,
    /// __attribute__((no_instrument_function)): 禁止 profiling 插桩
    no_instrument: bool,
    /// __attribute__((malloc)): 返回指针不别名已有内存
    is_malloc: bool,
    /// __attribute__((malloc (dealloc_fn, argno))): GCC11+ 释放函数提示
    malloc_dealloc: Option<String>,
    malloc_dealloc_argno: Option<u32>,
    /// __attribute__((alloc_size(N[,M]))): 参数 N(,M) 指定分配大小
    alloc_size: Option<(u32, Option<u32>)>,
    /// __attribute__((assume_aligned(N))): 返回指针对齐至少 N 字节
    assume_aligned: Option<usize>,
    /// __attribute__((warn_unused_result)): 返回值不应被忽略
    warn_unused_result: bool,
    /// __attribute__((sentinel)): 可变参函数需 NULL 结尾
    is_sentinel: bool,
    /// __attribute__((format_arg(N))): 第 N 个参数是格式字符串
    format_arg_idx: Option<u32>,
    /// C23 [[fallthrough]]: 标记 switch case 有意贯穿
    is_fallthrough: bool,
    /// C23 [[nodiscard]]: 函数返回值不应被忽略
    is_nodiscard: bool,
    /// __attribute__((transparent_union)): struct 字段透明联合
    transparent_union: bool,
    /// __attribute__((externally_visible)): 阻止 LTO 隐藏符号
    externally_visible: bool,
    /// __attribute__((mode(__DI__))): 类型模式 (SI/DI/HI/QI/word/SF/DF/TF/pointer)
    mode_name: Option<String>,
    /// C `inline` 关键字: GNU89 语义, 非 static inline 函数发射为 weak 符号
    is_inline: bool,
    /// __attribute__((scalar_storage_order("big-endian"|"little-endian"))):
    /// 结构体/联合体内所有标量成员按指定字节序存储. None = 默认本地序.
    scalar_storage_order: Option<String>,
}

/// 解析选项（Driver 传入）
#[derive(Debug, Default, Clone)]
pub struct ParseOptions {
    /// `-fpermissive`：未知 typedef 降级为 int 并告警（默认严格 E0009）
    pub permissive: bool,
    /// #pragma pack 变更历史: (行号, 新对齐). 供 struct 布局按位置查询
    pub pack_history: Vec<(u32, Option<usize>)>,
    /// #pragma weak 记录的弱符号集合
    pub weak_symbols: std::collections::HashSet<String>,
    /// `-Wint-truncation`: 整数截断警告
    pub warn_int_truncation: bool,
    /// `-Wint-conversion`: 整数↔指针隐式转换警告
    pub warn_int_conversion: bool,
    /// C23 模式 (-std=c23/gnu23): bool/true/false/alignas/thread_local/
    /// typeof_unqual 等 C23 关键字生效; 非 C23 模式保持普通标识符语义
    /// (兼容 `typedef _Bool bool;` 与 gnu11 内核代码)
    pub is_c23: bool,
    /// C89/GNU89 或 `-fpermissive`: 允许隐式函数声明降级为 int。
    pub allow_implicit_function_decl: bool,
    /// GNU 模式或 `-fpermissive`: 允许隐式 int 返回类型
    /// (如 `foo(x) { ... }` 等价于 `int foo(x) { ... }`).
    pub allow_implicit_int: bool,
    /// `-Wimplicit-declaration`: 未声明函数调用警告
    pub warn_implicit_decl: bool,
    /// `-Wimplicit-fallthrough`: switch case 隐式贯穿警告
    pub warn_implicit_fallthrough: bool,
    /// `-fcuda`: 启用 CUDA 函数限定符 (__global__/__device__/__host__)
    pub cuda: bool,
    /// `-fhip`: 启用 HIP 函数限定符 (同 CUDA 拼写)
    pub hip: bool,
    /// #pragma STDC FENV_ACCESS 状态: ON/DEFAULT 为 true.
    /// 供 codegen 对浮点操作插入 volatile 语义.
    pub fenv_access: bool,
    /// #pragma STDC FP_CONTRACT 状态: ON 为 true.
    pub fp_contract: bool,
    /// #pragma STDC CX_LIMITED_RANGE 状态: ON 为 true.
    pub cx_limited_range: bool,
    /// `-fshort-wchar`: wchar_t 为 2 字节 (UTF-16LE), 而非默认 4 字节 (UTF-32LE)
    pub short_wchar: bool,
    /// LP64 数据模型 (64-bit long/pointer): x86_64/AArch64/RISC-V 64/MIPS64.
    /// 供编译器内置 typedef (size_t/ptrdiff_t 等) 选择正确底层类型.
    pub is_lp64: bool,
}

impl ParsedAttrs {
    fn merge(&mut self, other: ParsedAttrs) {
        /// 布尔属性: other 为 true 则置位 (永不清除)
        macro_rules! mb {
            ($f:ident) => {
                if other.$f {
                    self.$f = true;
                }
            };
        }
        /// Option/String 属性: other 为 Some 则覆盖
        macro_rules! mo {
            ($f:ident) => {
                if other.$f.is_some() {
                    self.$f = other.$f;
                }
            };
        }
        /// Vec 属性: other 非空则追加
        macro_rules! mv {
            ($f:ident) => {
                if !other.$f.is_empty() {
                    self.$f.extend(other.$f);
                }
            };
        }

        mo!(section);
        mo!(alignment);
        mb!(is_weak);
        mo!(visibility);
        mb!(is_unused);
        mb!(is_cold);
        mb!(is_hot);
        mb!(is_noinline);
        mb!(is_always_inline);
        mb!(is_noreturn);
        mb!(is_constructor);
        mb!(is_destructor);
        mb!(returns_nonnull);
        if let Some(mut extra) = other.nonnull_params {
            match &mut self.nonnull_params {
                Some(current) if current.is_empty() => {},
                Some(current) if extra.is_empty() => *current = Vec::new(),
                Some(current) => current.append(&mut extra),
                None => self.nonnull_params = Some(extra),
            }
        }
        mb!(is_retain);
        mb!(is_used);
        mb!(is_flatten);
        mb!(is_global);
        mb!(is_device);
        mb!(is_host);
        mb!(is_naked);
        mb!(may_alias);
        mb!(is_packed);
        mb!(is_constexpr);
        mb!(is_pure);
        mb!(is_const_attr);
        mb!(returns_twice);
        mb!(no_instrument);
        mb!(is_malloc);
        mb!(warn_unused_result);
        mb!(is_sentinel);
        mb!(is_fallthrough);
        mb!(is_nodiscard);
        mb!(transparent_union);
        mb!(externally_visible);
        // is_inline: 由 C `inline` 关键字在 parse_type_mode 中设置,
        // 需要从 decl_attrs 合并 (但不从 __attribute__ 传播).
        // merge_attrs(leading_attrs, decl_attrs) 中 decl_attrs 是 second arg,
        // 所以这里合并 is_inline 是安全的.
        mb!(is_inline);
        mo!(register_name);
        mo!(cleanup_fn);
        mo!(alias_name);
        mo!(format_kind);
        mo!(format_string_idx);
        mo!(format_first_arg);
        mo!(copy_fn);
        mo!(error_msg);
        mo!(warning_msg);
        mo!(deprecated_msg);
        mo!(ifunc_resolver);
        mo!(tls_model);
        mo!(asm_label);
        mo!(mode_name);
        mo!(asm_output_template);
        mo!(alloc_size);
        mo!(malloc_dealloc);
        mo!(malloc_dealloc_argno);
        mo!(assume_aligned);
        mo!(ctor_priority);
        mo!(dtor_priority);
        mo!(format_arg_idx);
        mo!(vector_size);
        mv!(no_sanitize);
        mv!(target_clones);
        mo!(scalar_storage_order);
    }
}

#[derive(Default, Clone, Copy)]
struct StorageClass {
    is_extern: bool,
    is_static: bool,
    is_register: bool,
    is_thread_local: bool,
}

/// 枚举定义表项: (常量名, 值) 列表 + C23 可选底层类型
type EnumDef = (Arc<Vec<(String, i64)>>, Option<Box<QualType>>);

/// 分层作用域链: 替代每次块边界 clone 整个 HashMap 的高开销方案.
/// 进入块时 push 空层, 退出时 pop; 查找从内向外搜索.
struct ScopeChain {
    scopes: Vec<HashMap<String, Type>>,
}

impl ScopeChain {
    fn new() -> Self {
        Self {
            scopes: vec![HashMap::new()],
        }
    }
    fn insert(&mut self, key: String, val: Type) {
        self.scopes.last_mut().unwrap().insert(key, val);
    }
    fn get(&self, key: &str) -> Option<&Type> {
        self.scopes.iter().rev().find_map(|s| s.get(key))
    }
    fn contains_key(&self, key: &str) -> bool {
        self.scopes.iter().rev().any(|s| s.contains_key(key))
    }
    /// 检查名字是否存在于外层作用域 (不含当前最内层)
    fn exists_in_outer_scopes(&self, key: &str) -> bool {
        if self.scopes.len() < 2 {
            return false;
        }
        self.scopes[..self.scopes.len() - 1]
            .iter()
            .any(|s| s.contains_key(key))
    }
    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }
    /// 当前作用域深度（全局层 = 1）。给 `var_quals` 的遮蔽判据用。
    fn depth(&self) -> usize {
        self.scopes.len()
    }
    fn pop_scope(&mut self) {
        if self.scopes.len() > 1 {
            self.scopes.pop();
        }
    }
    fn clear(&mut self) {
        self.scopes.clear();
        self.scopes.push(HashMap::new());
    }
    fn all_keys(&self) -> HashSet<String> {
        let mut set = HashSet::new();
        for s in &self.scopes {
            for k in s.keys() {
                set.insert(k.clone());
            }
        }
        set
    }
    fn retain_globals(&mut self, globals: &HashMap<String, Type>) {
        for scope in &mut self.scopes {
            scope.retain(|k, _| globals.contains_key(k));
            // 保留下来的条目必须改回全局类型。这个函数在离开函数作用域时调用，
            // 此时 locals 里同名条目可能来自**参数**（如
            // `void f(struct b *v);` 的形参 v），它与文件作用域里
            // `extern struct a v;` 的类型不同。只按 key retain 会把参数类型
            // 留在「全局层」的缓存里，后续 `struct a v = {...}` 定义在
            // check_var_redecl 里先查到 locals 就误报
            // `E0007: conflicting types for redeclaration of 'v'`
            // （AMD dcn30_fpu.c 的 dcn3_0_ip 就是这样失败的）。
            for (k, v) in scope.iter_mut() {
                if let Some(g) = globals.get(k) {
                    *v = g.clone();
                }
            }
        }
    }
    fn load_globals(&mut self, globals: &HashMap<String, Type>) {
        self.scopes.clear();
        self.scopes.push(globals.clone());
    }
    fn snapshot(&self) -> Vec<HashMap<String, Type>> {
        self.scopes.clone()
    }
    fn restore(&mut self, snapshot: Vec<HashMap<String, Type>>) {
        self.scopes = snapshot;
    }
    /// 将所有层合并为单个 HashMap (内层覆盖外层)
    fn flatten(&self) -> HashMap<String, Type> {
        let mut map = HashMap::new();
        for scope in &self.scopes {
            for (k, v) in scope {
                map.insert(k.clone(), v.clone());
            }
        }
        map
    }
}

/// struct/union 定义注册项: `(字段列表, 是否 union, 对齐字节数, 是否反转 SSO 序, 是否 may_alias)`。
///
/// 键为 `"struct Name"` / `"union Name"` 形式的完整标签名; 字段列表为空表示
/// 前向声明占位, 待真正的定义出现时再补全 (`resolve_type_latest` 负责回填)。
type StructDefRecord = (Arc<Vec<Field>>, bool, usize, bool, bool);

pub struct Parser<'a> {
    lex: Lexer<'a>,
    cur: Tok,
    peek: Tok,
    diags: Vec<Diagnostic>,
    finished: bool,
    typedefs: HashMap<String, Type>,
    struct_defs: HashMap<String, StructDefRecord>,
    enum_defs: HashMap<String, EnumDef>,
    enum_consts: HashMap<String, (i64, Type)>, // 枚举常量: 值 + C23 底层类型
    locals: ScopeChain,                        // 分层作用域链 (替代单 HashMap + clone)
    /// 变量名 → (登记时的作用域深度, 限定符)。`const` 赋值检查用。
    /// 必须带深度：这张表以前只按**名字**建、只在换函数时清，于是
    /// `{ const int order = 3; }` 出块后仍然遮蔽外层那个可变的 `order`，后面的
    /// `order = 5;` 被误判成 `E0030: assignment of read-only variable 'order'`
    /// （实测 `mm/compaction.c:643`：617 行块内的 `const unsigned int order` 遮蔽了
    /// 函数作用域的同名变量；gcc 正常编过）。查表只认「登记深度 ≤ 当前深度」的
    /// 最后一条 ⇒ 出块自动失效，不依赖 push/pop 记账（本解析器里 push 与 pop
    /// 次数并不配对：块入口 push 两处、出口 pop 四处）。
    var_quals: HashMap<String, Vec<(usize, QualifierFlags)>>,
    /// 文件作用域变量的限定符（名字 → 限定符），**永不清除**。
    ///
    /// `var_quals` 换函数时会清空（函数体顶层的局部变量也登记在 depth==1，
    /// 无法按深度把它们和全局条目区分开），所以 `_Generic` 在函数体里
    /// 对文件作用域的 `static const T tbl[]` 做控制表达式时，要靠这张表
    /// 取回 const/volatile 并进退化的元素类型（C11 6.3.2.1p3；
    /// `drivers/net/ethernet/intel/*/ice_common.c` 的 pack_fields）。
    global_var_quals: HashMap<String, QualifierFlags>,
    /// const 局部变量的编译期值（名字 → [(作用域深度, 值)]，与 `var_quals` 同口径）。
    /// 只服务解析期需要 ICE 的求值：C 标准不把 const 局部算进 ICE，但 GCC 在
    /// `-O2` 下会折它们（`-O0` 不折）。内核 `drivers/nvme/common/auth.c` 的
    /// `const size_t label_len = sizeof(label) - 1; _Static_assert(label_len <= 255);`
    /// 就只在优化档位下过，而 dcc 以 `-O2` 编内核。
    const_locals: HashMap<String, Vec<(usize, i128)>>,
    globals: HashMap<String, Type>, // 全局变量名 → 类型 (永不清除)
    func_alignments: HashMap<String, usize>, // 函数名 → 对齐值 (from forward decl or def)
    func_decl_attrs: HashMap<String, ParsedAttrs>, // 函数名 → 声明时的属性 (用于继承到定义)
    /// 当前声明符累积到的「在指针链里撞到的属性」。
    ///
    /// `skip_ptr_qualifiers` 早期直接 `skip_attributes()` 丢弃它们，于是
    /// `int *__weak f(void)` 里的 weak 永远到不了 FuncDecl：符号发成 GLOBAL
    /// 而不是 WEAK（gcc 是 WEAK）。内核用大量这种写法的弱桩，与架构侧的强定义
    /// 同名，`ld -r vmlinux.o` 因此报 multiple definition。声明符入口清零、出口合并。
    declarator_attrs: ParsedAttrs,
    nodiscard_fns: HashSet<String>,   // C23 [[nodiscard]] 函数名集合
    in_function: bool,                // 是否在函数体内
    current_function: Option<String>, // 当前函数名 (供 __func__/__builtin_FUNCTION 等使用)
    pub last_variadic: bool,          // parse_params 是否遇到 ...
    decl_storage: StorageClass,       // 最近一次声明说明符中的存储类
    decl_attrs: ParsedAttrs,          // 类型说明符之间出现的 GNU 属性
    decl_auto_type: bool,             // __auto_type：类型由初始化表达式推导
    allow_named_type: bool,           // typeof 等上下文允许 Type::Named
    spec_quals: QualifierFlags,       // 当前声明说明符中捕获的限定符
    decl_quals: QualifierFlags,       // 声明符中捕获的限定符 (如 * const 中的 const)
    spec_addr_space: AddrSpace,       // 当前声明说明符中捕获的地址空间
    opts: ParseOptions,
    shadow_counter: i32, // 嵌套块遮蔽重命名计数器
    /// 语句表达式解析深度 (>0 时块内局部一律取唯一名)。
    /// 同一表达式里的几个 `({...})` 是**兄弟**作用域，不构成词法遮蔽，
    /// 但它们的值可能同时活着（`({..}) + ({..})`）；后端 var_map 按名唯一，
    /// 同名局部因此共用一帧槽，后一个覆写前一个。
    force_unique_locals: u32,
    parse_depth: u32,            // 递归深度计数器 (防止栈溢出)
    paren_decl_ty: Option<Type>, // 括号化声明符的类型 (如 int *(p[25]))
    /// `R (f(params))` 形式里、参数表之后还需消费的 `)` 个数。
    /// `(name(params))` 与 `(name)(params)` 等价，但前者参数表在外层括号**之内**；
    /// `parse_var_or_func` 的 `(name` 分支只把名字交回来、把参数表留给通用声明路径，
    /// 多出来的那层 `)` 必须由这里记账并在参数表之后吃掉，否则通用路径看到 `)` 会报
    /// `expected ';' or '{'`。内核站点：`drivers/scsi/qla2xxx/qla_tmpl.c` 的
    /// `typeof(qla27xx_fwdt_entry_call->call)(qla27xx_find_entry(uint type))`。
    paren_decl_params_close: usize,
    in_switch_depth: u32,        // switch 嵌套深度 (>0 表示在 switch 体内)
    block_ended_with_case: bool, // parse_block 是否因 case/default 而终止
    pending_close_brace: u32,    // 未消费的内层 '}' 计数 (Duff's device)
    // 仍打开的 Duff's device 内层块的遮蔽改名映射栈 (与 pending_close_brace
    // 对应的 scope 配对)。parse_block 因 case/default 提前终止时把本块的
    // shadow_map 移入此处, 使其对 parse_cases 随后收集的、词法上仍在同一块内
    // case 体及块内共享 label (如 next_tail) 继续生效, 直到匹配的 '}' 被消费。
    duff_shadow_stack: Vec<Vec<(String, String)>>,
    // 与 `pending_close_brace` 同步的收尾表 (内层块先入先出, '}' 也按此顺序被
    // parse_cases 消费)。表项非空表示该块是某个 `if` 的 then 块且因 case 标签
    // 提前终止: 记下那个 if 的 span (事后按 span 定位 AST 节点) 与要插在 '}' 处
    // 跳过标签名。`if (c) { fallthrough; case X: ... } else ...` 这种「case
    // 标签落在 if 块里」的 GNU 形状靠它把被推迟的 else 接回去。
    duff_close_fixups: Vec<Option<(Span, String)>>,
    /// 体内 **块作用域 extern 声明**上提成文件作用域的那批声明（按名字去重）。
    /// 详见 `hoist_block_extern`。
    hoisted_externs: Vec<Decl>,
    hoisted_extern_names: std::collections::HashSet<String>,
    pub token_count: u64, // 已消费的 token 数量 (供 profile 使用)
}

pub fn parse(src: &[u8], file: &str) -> (Program, Vec<Diagnostic>) {
    parse_with_opts(src, file, ParseOptions::default())
}

pub fn parse_with_opts(src: &[u8], file: &str, opts: ParseOptions) -> (Program, Vec<Diagnostic>) {
    let mut p = Parser::new(src, file, opts);
    p.program()
}

/// 解析并返回额外的统计信息 (token 数量)。
/// 供 --profile-parse 使用, 不影响标准 parse_with_opts 的返回类型。
pub fn parse_with_stats(
    src: &[u8],
    file: &str,
    opts: ParseOptions,
) -> (Program, Vec<Diagnostic>, u64) {
    let mut p = Parser::new(src, file, opts);
    let (prog, diags) = p.program();
    (prog, diags, p.token_count)
}

impl<'a> Parser<'a> {
    pub fn new(src: &'a [u8], file: &str, opts: ParseOptions) -> Self {
        let mut lex = Lexer::new(src, file);
        let cur = lex.next_tok();
        let peek = lex.next_tok();
        let mut p = Self {
            lex,
            cur,
            peek,
            diags: vec![],
            finished: false,
            typedefs: HashMap::new(),
            struct_defs: HashMap::new(),
            enum_defs: HashMap::new(),
            enum_consts: HashMap::new(),
            locals: ScopeChain::new(),
            var_quals: HashMap::new(),
            global_var_quals: HashMap::new(),
            const_locals: HashMap::new(),
            globals: HashMap::new(),
            func_alignments: HashMap::new(),
            func_decl_attrs: HashMap::new(),
            declarator_attrs: ParsedAttrs::default(),
            nodiscard_fns: HashSet::new(),
            in_function: false,
            current_function: None,
            last_variadic: false,
            decl_storage: StorageClass::default(),
            decl_attrs: ParsedAttrs::default(),
            decl_auto_type: false,
            allow_named_type: false,
            spec_quals: QualifierFlags::NONE,
            decl_quals: QualifierFlags::NONE,
            spec_addr_space: AddrSpace::None,
            opts,
            shadow_counter: 0,
            force_unique_locals: 0,
            parse_depth: 0,
            paren_decl_ty: None,
            paren_decl_params_close: 0,
            in_switch_depth: 0,
            block_ended_with_case: false,
            pending_close_brace: 0,
            duff_shadow_stack: Vec::new(),
            duff_close_fixups: Vec::new(),
            hoisted_externs: Vec::new(),
            hoisted_extern_names: std::collections::HashSet::new(),
            token_count: 2, // cur + peek are pre-fetched
        };
        // C23 nullptr_t: 内置类型 (等价 nullptr 表达式所对应的 (void*)0)
        // 系统头 (glibc stddef.h) 若重复定义, register_typedef 按
        // types_compatible 允许兼容重定义, 不会报错.
        p.typedefs
            .insert("nullptr_t".to_string(), Type::Ptr(Box::new(Type::Void.into())));
        // 编译器内置 typedef: size_t/ptrdiff_t/intptr_t/uintptr_t.
        // GCC/Clang 在编译器层提供这些类型, 不依赖系统头文件.
        // 系统头 (glibc stddef.h) 若重复定义, register_typedef 按
        // is_integer_typedef 允许整型别名覆盖, 不会报错.
        if p.opts.is_lp64 {
            // LP64: long = 64-bit, size_t = unsigned long
            p.typedefs.insert("size_t".to_string(), Type::ULong);
            p.typedefs.insert("ptrdiff_t".to_string(), Type::Long);
            p.typedefs.insert("intptr_t".to_string(), Type::Long);
            p.typedefs.insert("uintptr_t".to_string(), Type::ULong);
        } else {
            // ILP32: int = 32-bit, size_t = unsigned int
            p.typedefs.insert("size_t".to_string(), Type::UInt);
            p.typedefs.insert("ptrdiff_t".to_string(), Type::Int);
            p.typedefs.insert("intptr_t".to_string(), Type::Int);
            p.typedefs.insert("uintptr_t".to_string(), Type::UInt);
        }
        p
    }
    fn advance(&mut self) {
        self.cur = std::mem::replace(&mut self.peek, self.lex.next_tok());
        self.token_count += 1;
    }

    /// 增加递归深度并检查限制
    // `Diagnostic` 在整条 parser 错误链上复用, 不为单个深度查询装箱。
    #[allow(clippy::result_large_err)]
    fn enter_recursion(&mut self) -> Result<(), Diagnostic> {
        self.parse_depth += 1;
        // 64MB 栈线程足以处理深层嵌套 (如 limits-declparen.c 的 10000 层括号)
        if self.parse_depth > 16384 {
            return Err(Diagnostic::err(
                "E0001",
                "maximum recursion depth exceeded (expression too nested)",
                self.cur.span.clone(),
            ));
        }
        Ok(())
    }

    /// 减少递归深度
    fn leave_recursion(&mut self) {
        self.parse_depth = self.parse_depth.saturating_sub(1);
    }

    /// 解包指针/数组外层后比较 struct/union/enum 标签是否兼容
    /// 同标签且任一方不完整 (或字段完全相同) 即视为兼容类型
    fn tag_compatible(a: &Type, b: &Type) -> bool {
        fn unwrap(t: &Type) -> &Type {
            match t {
                Type::Ptr(inner) => unwrap(&inner.base),
                Type::Array(inner, _) => unwrap(&inner.base),
                other => other,
            }
        }
        match (unwrap(a), unwrap(b)) {
            (Type::Struct(an, af, _, false, _), Type::Struct(bn, bf, _, false, _)) => {
                an == bn && (af.is_empty() || bf.is_empty() || af == bf)
            },
            (Type::Union(an, af, _, false, _), Type::Union(bn, bf, _, false, _)) => {
                an == bn && (af.is_empty() || bf.is_empty() || af == bf)
            },
            // enum 同标签兼容: 前向声明 (空 values) 与完整定义视为同一类型
            (Type::Enum(an, av, _), Type::Enum(bn, bv, _)) => {
                an == bn && (av.is_empty() || bv.is_empty() || av == bv)
            },
            _ => false,
        }
    }

    /// 给定源行号, 查找 #pragma pack 历史中的当前 packing 对齐
    /// pack_history 按行号升序, 找到最后一个 l <= line 的条目即生效值
    pub fn pack_at_line(&self, line: u32) -> Option<usize> {
        let mut current: Option<usize> = None;
        for &(l, pack) in &self.opts.pack_history {
            if l <= line {
                current = pack;
            } else {
                break;
            }
        }
        current
    }

    /// 当前行处是否标记为弱符号 (#pragma weak name)
    pub fn is_weak_symbol(&self, name: &str) -> bool {
        self.opts.weak_symbols.contains(name)
    }

    /// 保存解析器/词法位置，供试探性解析后回退
    fn bookmark(&self) -> (usize, u32, u32, Tok, Tok) {
        (self.lex.pos, self.lex.line, self.lex.col, self.cur.clone(), self.peek.clone())
    }
    fn restore(&mut self, (pos, line, col, cur, peek): (usize, u32, u32, Tok, Tok)) {
        self.lex.pos = pos;
        self.lex.line = line;
        self.lex.col = col;
        self.cur = cur;
        self.peek = peek;
    }

    fn err_here(&mut self, code: &'static str, msg: impl Into<String>, hint: Option<&str>) {
        let mut d = Diagnostic::err(code, msg, self.cur.span.clone());
        if let Some(h) = hint {
            d.hint = Some(h.into());
        }
        self.diags.push(d);
    }
    fn warn_here(&mut self, code: &'static str, msg: impl Into<String>, hint: Option<&str>) {
        let mut d = Diagnostic::warn(code, msg, self.cur.span.clone());
        if let Some(h) = hint {
            d.hint = Some(h.into());
        }
        self.diags.push(d);
    }
    /// C23 [[nodiscard]] 检查: 如果表达式是对 nodiscard 函数的调用,
    /// 且返回值被丢弃 (作为语句表达式), 发射警告.
    fn check_nodiscard_call(&mut self, e: &Expr) {
        if let Expr::Call { callee, span, .. } = e {
            if let Expr::Ident { name, .. } = callee.as_ref() {
                if self.nodiscard_fns.contains(&name.name) {
                    self.diags.push(Diagnostic::warn(
                        "W0401",
                        format!(
                            "ignoring return value of '{}' declared with [[nodiscard]]",
                            name.name
                        ),
                        span.clone(),
                    ));
                }
            }
        }
    }
    /// 严格类型转换检查: 返回 Some(diag) 当出现以下情况:
    ///   1. 整型截断 (例如 (char)0x100, 由 warn_int_truncation 控制)
    ///   2. 整数 ↔ 指针隐式转换 (由 warn_int_conversion 控制)
    ///
    /// 仅在显式 (type)expr 强制转换路径触发; 隐式 cast 走 IR。
    fn check_strict_conversion(
        &self,
        from: &Type,
        to: &Type,
        sp: crate::diagnostics::Span,
    ) -> Option<Diagnostic> {
        use crate::ast::Type::*;
        let from_int_bits = match from {
            Bool | Char | SChar | UChar => Some(8),
            Short | UShort => Some(16),
            Int | UInt | Enum(_, _, _) => Some(32),
            Long | ULong => Some(64),
            LongLong | ULongLong => Some(64),
            Int128 | UInt128 => Some(128),
            _ => None,
        };
        let to_int_bits = match to {
            Bool | Char | SChar | UChar => Some(8),
            Short | UShort => Some(16),
            Int | UInt | Enum(_, _, _) => Some(32),
            Long | ULong => Some(64),
            LongLong | ULongLong => Some(64),
            Int128 | UInt128 => Some(128),
            _ => None,
        };
        // 整数截断: 仅当 const_eval 已可算 + 超出范围
        if let (Some(from_b), Some(to_b)) = (from_int_bits, to_int_bits) {
            if to_b < from_b && self.opts.warn_int_truncation {
                // 看是否紧跟字面量
                return Some(Diagnostic::warn(
                    "W0301",
                    format!(
                        "integer conversion from {} to {} bits may lose information",
                        from_b, to_b
                    ),
                    sp,
                ));
            }
        }
        // 整数 ↔ 指针转换
        let from_is_ptr = matches!(from, Ptr(_) | Func(_, _));
        let to_is_ptr = matches!(to, Ptr(_) | Func(_, _));
        if from_is_ptr != to_is_ptr && self.opts.warn_int_conversion {
            let dir = if from_is_ptr {
                "pointer to integer"
            } else {
                "integer to pointer"
            };
            return Some(Diagnostic::warn(
                "W0302",
                format!("implicit conversion from {} (use an explicit cast if intended)", dir),
                sp,
            ));
        }
        None
    }
    /// 解析类型到最新的 struct/union 定义。
    /// 用于 typedef 引用前向声明的 struct 时，获取已完成字段的版本。
    ///
    /// 只在**有 tag 名**时回查：匿名 struct/union 的 name 是空串，而 `struct
    /// { ... }` 定义会把这个空串当键写进 `struct_defs`。若空名也回查，
    /// `typedef struct {} netdevice_tracker;` 这种空类型就会在后续出现别的
    /// 匿名结构体后突然“长出”那一个的字段 —— 同一头文件在不同 TU 里 sizeof
    /// 各不相同（实测 0/2/4/24 都有），把 `struct inet6_dev` 之类跨 TU 的布局
    /// 撕成互不兼容的两套（内核里 idev->refcnt 一边 0x268 一边 0x280）。
    fn resolve_type_latest(&self, ty: &Type) -> Type {
        match ty {
            Type::Struct(name, fields, _, _, may_alias)
                if fields.is_empty() && !name.is_empty() =>
            {
                if let Some((f, _, a, reverse_sso, defined_may_alias)) = self.struct_defs.get(name)
                {
                    if !f.is_empty() {
                        return Type::Struct(
                            name.clone(),
                            Arc::clone(f),
                            *a,
                            *reverse_sso,
                            *may_alias || *defined_may_alias,
                        );
                    }
                }
                ty.clone()
            },
            Type::Union(name, fields, _, _, may_alias) if fields.is_empty() && !name.is_empty() => {
                if let Some((f, _, a, reverse_sso, defined_may_alias)) = self.struct_defs.get(name)
                {
                    if !f.is_empty() {
                        return Type::Union(
                            name.clone(),
                            Arc::clone(f),
                            *a,
                            *reverse_sso,
                            *may_alias || *defined_may_alias,
                        );
                    }
                }
                ty.clone()
            },
            _ => ty.clone(),
        }
    }
    /// `resolve_type_latest` 的递归版: 下钻**包装层** (Ptr / Array / Vector /
    /// Atomic / Complex / Imaginary / Func 的返回与参数), 把每一层里字段为空的
    /// 前向声明 struct/union 换成 `struct_defs` 里的最新定义。
    ///
    /// 成员的 `Field.ty` 在**声明该成员时**就冻结了: `struct VdbeFrame { Mem
    /// *aMem; }` 早于 `struct sqlite3_value {...}`, 于是该字段永远是
    /// `Ptr(Struct(空字段))`。顶层版只认裸 struct/union, 指不到 `Ptr` 里面
    /// 那一层, 于是 `pFrame->aMem[i]` 的元素步长取到 0 —— 下标不乘元素大小
    /// (SQLite 触发器 NEW./OLD. 读错内存单元的根因)。包装层之外的 struct
    /// 本体不必下钻: 它的字段各自再经本函数解析。
    fn resolve_type_latest_deep(&self, ty: &Type) -> Type {
        let deep_q = |q: &QualType| QualType {
            base: Self::resolve_type_latest_deep(self, &q.base),
            quals: q.quals,
            addr_space: q.addr_space,
        };
        match ty {
            Type::Ptr(q) => Type::Ptr(Box::new(deep_q(q))),
            Type::Array(q, n) => Type::Array(Box::new(deep_q(q)), n.clone()),
            Type::Vector(q, n) => Type::Vector(Box::new(deep_q(q)), *n),
            Type::Atomic(q) => Type::Atomic(Box::new(deep_q(q))),
            Type::Complex(q) => Type::Complex(Box::new(deep_q(q))),
            Type::Imaginary(q) => Type::Imaginary(Box::new(deep_q(q))),
            Type::Func(ret, params) => {
                Type::Func(Box::new(deep_q(ret)), params.iter().map(deep_q).collect())
            },
            other => self.resolve_type_latest(other),
        }
    }
    /// 登记 typedef；GCC 允许兼容或整型别名的重复 typedef（宿主头文件常见）
    fn register_typedef(&mut self, name: &Ident, ty: Type) -> bool {
        if let Some(existing) = self.typedefs.get(&name.name) {
            if Self::types_compatible(existing, &ty)
                || (Self::is_integer_typedef(existing) && Self::is_integer_typedef(&ty))
                || Self::typedef_redef_allowed(existing, &ty)
            {
                // 允许的重定义必须覆盖旧类型: typedef 有块作用域, 不同
                // 函数的同名 typedef (如 20040423-1 的匿名 VM struct) 各自
                // 使用点应解析到最近一次定义, 否则后面的函数会误用
                // 前一个函数的 VLA 结构类型
                self.typedefs.insert(name.name.clone(), ty);
                return true;
            }
            self.diags.push(
                Diagnostic::err(
                    "E0005",
                    format!("duplicate typedef '{}'", name.name),
                    name.span.clone(),
                )
                .with_hint("each typedef name may only be defined once"),
            );
            return false;
        }
        self.typedefs.insert(name.name.clone(), ty);
        true
    }
    /// 变量/参数重声明类型冲突报 E0007
    /// locals 是扁平 HashMap，无法区分同函数内嵌套块的
    /// 重声明（合法 C 语义：内层遮蔽外层）。原实现在嵌套块内
    /// 重声明同名变量会误报 E0007。libdecnumber 的 decBasic.c
    /// 在外层 `uInt div[]` 之内的内层块又声明 `uint64_t div=...`
    /// 就属于这种情况。规则：
    ///   - 同类型: 允许
    ///   - 函数体内: 允许 (嵌套块遮蔽 / 遮蔽全局)
    ///   - 文件作用域且不同类型: 报 E0007
    ///     例外: `extern struct gstr x;` (不完整) + `struct gstr x;` (完整
    ///     定义) 是合法 C (从声明变为定义). 跳过该情形.
    fn check_var_redecl(&mut self, name: &str, ty: &Type, span: Span) -> bool {
        if let Some(existing) = self.locals.get(name).or_else(|| self.globals.get(name)) {
            if existing == ty {
                return true;
            }
            // 函数体内允许遮蔽 (嵌套块 / 遮蔽全局)
            if self.in_function {
                return true;
            }
            // 允许同一 struct/union 标签的重声明: C11 6.2.5p22 规定同标签的
            // struct/union 无论是否完整都是同一类型. dcc 的 Type 携带字段列表,
            // 导致 Ptr(Struct(name,[])) != Ptr(Struct(name,fields)), 例如内核
            // sched.h `extern struct pid *cad_pid;` (标签不完整) 之后源文件里
            // `struct pid *cad_pid;` (标签已完整定义) 就会误报. 解包指针/数组
            // 外层后按标签名比较: 同标签且任一方不完整 (或字段相同) 即兼容.
            if Self::tag_compatible(existing, ty) {
                return true;
            }
            // 文件作用域且类型不匹配: 报 E0007
            self.diags.push(
                Diagnostic::err(
                    "E0007",
                    format!("conflicting types for redeclaration of '{}'", name),
                    span,
                )
                .with_hint("use the same type as the previous declaration"),
            );
            return false;
        }
        true
    }
    /// 声明说明符后是否像声明符（非类型名）
    fn peek_decl_context(&self) -> bool {
        matches!(
            self.peek.kind,
            TokKind::Semi
                | TokKind::Comma
                | TokKind::Assign
                | TokKind::LParen
                | TokKind::Star
                | TokKind::LBracket
        )
    }
    /// typeof 括号内是类型形式还是表达式形式
    fn typeof_operand_is_type_form(&self) -> bool {
        if self.cur.kind == TokKind::Ident {
            // __builtin_* 是内建函数 (表达式), 永远按表达式形式解析 typeof,
            // 否则会被误判为类型形式而尝试把 `(__builtin_x())` 当类型解析失败.
            if self.cur.text.starts_with("__builtin_") {
                return false;
            }
            match self.cur.text.as_str() {
                "_Generic"
                | "nullptr"
                | "sizeof"
                | "__builtin_choose_expr"
                | "__builtin_offsetof"
                | "offsetof"
                | "__alignof__"
                | "_Alignof"
                | "__alignof"
                | "__builtin_types_compatible_p" => return false,
                _ => {},
            }
            let n = self.cur.text.clone();
            if self.typedefs.contains_key(&n) {
                return true;
            }
            if self.locals.contains_key(&n) || self.globals.contains_key(&n) {
                return false;
            }
            // Enum constants are values, not types
            if self.enum_consts.contains_key(&n) {
                return false;
            }
        }
        if self.is_type_start() {
            return true;
        }
        if self.cur.kind == TokKind::Ident {
            return true;
        }
        false
    }
    fn has_storage_without_base(&self, base: &Option<Type>) -> bool {
        base.is_none()
            && (self.decl_storage.is_static
                || self.decl_storage.is_extern
                || self.decl_storage.is_register)
    }
    fn expect(&mut self, k: TokKind, what: &str) -> bool {
        if self.cur.kind == k {
            self.advance();
            return true;
        }
        // DEBUG: show actual token for line mapping diagnosis
        if std::env::var("DCC_DEBUG_PARSE").is_ok() {
            eprintln!(
                "DEBUG-PARSE: expected {} got {:?} text={:?} line={} col={} file={}",
                what,
                self.cur.kind,
                self.cur.text,
                self.cur.span.line,
                self.cur.span.col,
                self.cur.span.file
            );
        }
        self.err_here(
            "E0001",
            format!("expected {}, got {:?}", what, self.cur.kind),
            Some("check the syntax near this position"),
        );
        false
    }
    /// 将 __attribute__((mode(...))) 的模式名映射为对应的 Type
    /// SI=32bit, DI=64bit, HI=16bit, QI=8bit, word=pointer-sized
    /// SF=float, DF=double, TF=long double, pointer=uintptr
    fn mode_to_type(&self, mode: &str, is_unsigned: bool) -> Option<Type> {
        match mode {
            "QI" => Some(if is_unsigned { Type::UChar } else { Type::SChar }),
            "HI" => Some(if is_unsigned { Type::UShort } else { Type::Short }),
            "SI" => Some(if is_unsigned { Type::UInt } else { Type::Int }),
            "DI" => Some(if is_unsigned { Type::ULong } else { Type::Long }),
            "word" => Some(if is_unsigned { Type::ULong } else { Type::Long }),
            "SF" => Some(Type::Float),
            "DF" => Some(Type::Double),
            "TF" => Some(Type::LongDouble),
            "pointer" => Some(Type::ULong), // pointer-sized uint
            _ => None,
        }
    }
    /// 静默剥离 __attribute__((...)): GNU 扩展属性不影响代码生成
    fn skip_attributes(&mut self) {
        while self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
            self.advance(); // __attribute__
            if self.cur.kind == TokKind::LParen {
                self.advance();
            } // (
            if self.cur.kind == TokKind::LParen {
                self.advance();
            } // (
            let mut depth = 2i32;
            while depth > 0 && self.cur.kind != TokKind::Eof {
                if self.cur.kind == TokKind::LParen {
                    depth += 1;
                } else if self.cur.kind == TokKind::RParen {
                    depth -= 1;
                }
                self.advance();
            }
        }
    }

    /// 跳过属性并提取 aligned 值和 packed 标记。
    /// 用于字段级 __attribute__((aligned(N))) 和 __attribute__((packed)) 解析。
    fn skip_attributes_extract_aligned(&mut self) -> (Option<usize>, bool) {
        let mut aligned: Option<usize> = None;
        let mut packed = false;
        while self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
            self.advance(); // __attribute__
            if self.cur.kind == TokKind::LParen {
                self.advance();
            } // (
            if self.cur.kind == TokKind::LParen {
                self.advance();
            } // (
              // 解析内部属性列表
            let mut depth = 2i32;
            while depth > 0 && self.cur.kind != TokKind::Eof {
                // 在 depth==2 时检测 "aligned" 和 "packed"。
                // 名字要先 trim 下划线再比：GNU 允许 `__aligned__` / `__packed__`
                // 拼写，内核的 `____cacheline_aligned` 正是
                // `__attribute__((__aligned__(SMP_CACHE_BYTES)))`。旧写法只认
                // 不带下划线的拼写，字段级 `__aligned__` 于是被静默丢弃——实测
                // `struct module` 的 `mem[] __module_memory_align` 少 8 字节
                // 填充（mem 0x138 vs gcc 0x140），`exit` 偏到 0x478，dcc 编的
                // 内核与外部模块（或反之）结构布局不一致。声明级
                // `parse_attributes` 一直 trim（见 "aligned" 分支），两处必须同口径。
                let attr_name = self.cur.text.trim_matches('_');
                if depth == 2 && self.cur.kind == TokKind::Ident && attr_name == "aligned" {
                    self.advance();
                    if self.cur.kind == TokKind::LParen {
                        self.advance(); // (
                                        // 进入参数括号要计入 depth：下面「跳过到匹配的 )」会吃掉一个
                                        // 右括号，若此处不 +1，attribute 自己的两个 `)` 就少配对一个，
                                        // 残留的 `)` 一直留给调用方 —— 实测
                                        // `__aligned(( + 0) ? : SMP_CACHE_BYTES)`（内核
                                        // `__cacheline_group_begin_aligned`）在结构体尾部报
                                        // E0003/E0004。旧代码因 `__aligned__` 拼写被忽略从不进这里。
                        depth += 1;
                        // 解析对齐值：与声明级 `aligned` 同一个坑 —— 字段级
                        // `__aligned(__LIBETH_XDP_BUFF_ALIGN)` 也是任意常量表达式
                        // （含 IS_ALIGNED/typeof），走统一求值入口。
                        if let Some(v) = self.parse_aligned_value() {
                            aligned = Some(v);
                        }
                        // 跳过到匹配的 )
                        let mut inner_depth = 1i32;
                        while inner_depth > 0 && self.cur.kind != TokKind::Eof {
                            if self.cur.kind == TokKind::LParen {
                                inner_depth += 1;
                            } else if self.cur.kind == TokKind::RParen {
                                inner_depth -= 1;
                            }
                            if inner_depth > 0 {
                                self.advance();
                            }
                        }
                        if self.cur.kind == TokKind::RParen {
                            self.advance(); // )
                            depth -= 1;
                        }
                    } else {
                        // __attribute__((aligned)) 无参数默认为 16
                        aligned = Some(16);
                    }
                } else if depth == 2 && self.cur.kind == TokKind::Ident && attr_name == "packed" {
                    packed = true;
                    self.advance();
                } else if self.cur.kind == TokKind::LParen {
                    depth += 1;
                    self.advance();
                } else if self.cur.kind == TokKind::RParen {
                    depth -= 1;
                    self.advance(); // 总是前进, 包括最后一个 )
                } else {
                    self.advance();
                }
            }
        }
        (aligned, packed)
    }

    /// 解析 `aligned(...)` / `assume_aligned(...)` 的参数值。
    ///
    /// 主路径走通用表达式解析 + `const_eval`：内核对齐值是任意常量表达式
    /// （`IS_ALIGNED(sizeof(x), 16) ? 16 : …`、`(x + a - 1) & ~(a - 1)`、
    /// `typeof` 转换……），手写子集解析器总会漏；`const_eval` 内置的
    /// `__builtin_constant_p` / `__builtin_clz*` 也覆盖 `roundup_pow_of_two()`。
    /// 失败（语法错、非常量）时回退到 [`Self::parse_aligned_expr`] 并把试探
    /// 期间产生的诊断撤销，避免噪声。
    fn parse_aligned_value(&mut self) -> Option<usize> {
        let mark = self.bookmark();
        let diag_len = self.diags.len();
        let mut value = None;
        if let Some(e) = self.parse_expr_bp(2) {
            if self.cur.kind == TokKind::RParen {
                if let Ok(i) = crate::const_eval::eval(&e) {
                    if i > 0 {
                        value = Some(i as usize);
                    }
                }
            }
        }
        if value.is_some() {
            return value;
        }
        self.restore(mark);
        self.diags.truncate(diag_len);
        let mut depth = 0i32;
        self.parse_aligned_expr(&mut depth)
    }

    /// Parse a constant expression inside `__attribute__((aligned(...)))`.
    /// 支持：数字字面量、`sizeof(type)`、枚举常量、`+ - * /`、`<< >>`、
    /// 比较/逻辑运算、`?:`、`__builtin_constant_p` / `__builtin_clz*` / `__ilog2_*`。
    fn parse_aligned_expr(&mut self, depth: &mut i32) -> Option<usize> {
        let val = self.parse_aligned_cmp(depth);
        // 条件表达式（C 的 `c ? a : b` 与 GNU 省略中间的 `c ?: b`）。
        // 内核 `__cacheline_group_begin/end_aligned` 展开后的对齐就是
        // `(__VA_ARGS__ + 0) ? : SMP_CACHE_BYTES`：`__VA_ARGS__` 为空时
        // 就是 `0 ?: 64` ⇒ 64。旧实现不认识 `? :`，在参数里停住，
        // 剩下的 token 让 struct 声明尾部多出一个 `)`（实测
        // `include/net/netns/ipv4.h` 报 E0003/E0004）。
        if self.cur.kind == TokKind::Question {
            self.advance();
            let then_v = if self.cur.kind == TokKind::Colon {
                val
            } else {
                self.parse_aligned_expr(depth)
            };
            if self.cur.kind == TokKind::Colon {
                self.advance();
            }
            let else_v = self.parse_aligned_expr(depth);
            return match val {
                Some(c) if c != 0 => then_v,
                Some(_) => else_v,
                // 条件求不出常量：只有两支同值才算常量。
                None => match (then_v, else_v) {
                    (Some(a), Some(b)) if a == b => Some(a),
                    _ => None,
                },
            };
        }
        val
    }

    /// 比较/逻辑运算，结果为 0/1。`include/linux/log2.h` 的 `roundup_pow_of_two()`
    /// 展开后是 `sizeof(x) == 1 ? … : ((x) < 2 ? 0 : …) ? … : …`，旧实现只认
    /// `+ - << >>`，遇到 `==`/`<` 就提前返回：外层 `(` 没被消费，token 流错位，
    /// `drivers/net/wireless/intel/iwlwifi/mvm/mvm.h:715` 的 `__aligned(...)`
    /// 报一大片 E0003/E0004。
    fn parse_aligned_cmp(&mut self, depth: &mut i32) -> Option<usize> {
        let mut val = self.parse_aligned_additive(depth);
        while matches!(
            self.cur.kind,
            TokKind::EqEq
                | TokKind::Ne
                | TokKind::Lt
                | TokKind::Le
                | TokKind::Gt
                | TokKind::Ge
                | TokKind::AndAnd
                | TokKind::OrOr
        ) {
            let op = self.cur.kind;
            self.advance();
            let rhs = self.parse_aligned_additive(depth);
            val = match (val, rhs) {
                (Some(a), Some(b)) => Some(match op {
                    TokKind::EqEq => a == b,
                    TokKind::Ne => a != b,
                    TokKind::Lt => a < b,
                    TokKind::Le => a <= b,
                    TokKind::Gt => a > b,
                    TokKind::Ge => a >= b,
                    TokKind::AndAnd => a != 0 && b != 0,
                    _ => a != 0 || b != 0,
                } as usize),
                _ => None,
            };
        }
        val
    }

    /// `+ - << >>` 链（含左侧开头的单次运算，与原实现同口径）。
    fn parse_aligned_additive(&mut self, depth: &mut i32) -> Option<usize> {
        let result = self.parse_aligned_term(depth);
        // Handle +, -, <<, >> at this level, then let `parse_aligned_rest`
        // continue the chain; a non-operator token ends the expression.
        let op = match self.cur.kind {
            TokKind::Plus | TokKind::Minus | TokKind::Shl | TokKind::Shr => Some(self.cur.kind),
            _ => None,
        };
        if let Some(op) = op {
            self.advance();
            let rhs = self.parse_aligned_term(depth);
            let acc = match (result, rhs) {
                (Some(l), Some(r)) => Some(match op {
                    TokKind::Plus => l + r,
                    TokKind::Minus => l - r,
                    TokKind::Shl => l << r,
                    _ => l >> r,
                }),
                // 任一侧求不出常量 ⇒ 整个表达式无法求值。旧写法把
                // `1 << <unknown>` 折成 1（见 `1 << PWQ_SHIFT`），
                // 对齐被静默降级成自然对齐，比「放弃提升对齐」更危险。
                // 注意仍要把剩下的 `+ -` 链吃完：后面的 `? :` 还在等我们，
                // 直接 return 会把 token 流交给调用方而错位。
                _ => None,
            };
            self.parse_aligned_rest_opt(depth, acc)
        } else {
            result
        }
    }

    fn parse_aligned_rest(&mut self, depth: &mut i32, acc: usize) -> Option<usize> {
        self.parse_aligned_rest_opt(depth, Some(acc))
    }

    /// 循环吃掉 `+ - << >>` 链；`acc` 为 `None` 时仍继续消费 token，
    /// 只是结果不可求值。
    fn parse_aligned_rest_opt(&mut self, depth: &mut i32, mut acc: Option<usize>) -> Option<usize> {
        while matches!(self.cur.kind, TokKind::Plus | TokKind::Minus | TokKind::Shl | TokKind::Shr)
        {
            let op = self.cur.kind;
            self.advance();
            let rhs = self.parse_aligned_term(depth);
            acc = match (acc, rhs) {
                (Some(a), Some(r)) => Some(match op {
                    TokKind::Plus => a + r,
                    TokKind::Minus => a - r,
                    TokKind::Shl => a << r,
                    _ => a >> r,
                }),
                _ => None,
            };
        }
        acc
    }

    // `r == 0` 时整除结果取 `l`（不求值成「不可知」）是 `__aligned()` 的语义约定，
    // 不能换成 `checked_div`（那会把除零变成整体不可求值）。
    #[allow(clippy::manual_checked_ops)]
    fn parse_aligned_term(&mut self, depth: &mut i32) -> Option<usize> {
        let mut result = self.parse_aligned_atom(depth);
        while self.cur.kind == TokKind::Star || self.cur.kind == TokKind::Slash {
            let op = self.cur.kind;
            self.advance();
            let rhs = self.parse_aligned_atom(depth);
            match (result, rhs) {
                (Some(l), Some(r)) => {
                    result = Some(if op == TokKind::Star {
                        l * r
                    } else if r != 0 {
                        l / r
                    } else {
                        l
                    });
                },
                // `a op <unknown>` 不可求值: 整体作废, 不能退回 `a`。
                _ => result = None,
            }
        }
        result
    }

    fn parse_aligned_atom(&mut self, depth: &mut i32) -> Option<usize> {
        // 一元 `+`：内核对齐宏预处理后是 `( + 0) ? : SMP_CACHE_BYTES`
        // （`__VA_ARGS__` 为空时的形状）。旧实现落到 Unknown token 分支把
        // `+` 吃掉就返回，后面的 `0` 没人处理。
        if self.cur.kind == TokKind::Plus {
            self.advance();
            return self.parse_aligned_atom(depth);
        }
        // sizeof(type) or sizeof expr
        if self.cur.kind == TokKind::KwSizeof
            || (self.cur.kind == TokKind::Ident && self.cur.text == "sizeof")
        {
            self.advance();
            if self.cur.kind == TokKind::LParen {
                self.advance();
                *depth += 1;
                // Try to parse as sizeof(type)
                let ty = self.parse_type_name();
                let sz = match ty {
                    Some(t) => Some(t.size()),
                    None => {
                        // sizeof(expr)：`roundup_pow_of_two()` 展开里有
                        // `sizeof((sizeof(x)) - 1)`。这里求不出值，但必须把
                        // 括号内的表达式吃完，否则 token 流与括号计数错位。
                        let _ = self.parse_aligned_expr(depth);
                        None
                    },
                };
                // Consume closing ')'
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                    *depth -= 1;
                }
                return sz;
            }
            return Some(8); // fallback
        }
        // 函数/内建调用：内核对齐宏展开后含
        //   `__builtin_constant_p(sizeof(x))`（实参必为常量表达式 ⇒ 1）
        //   `63 - __builtin_clzll(n - 1)`、`__ilog2_u32/u64(n - 1)`
        // 其余未知函数（`__roundup_pow_of_two(...)`）无法求值，但必须把括号
        // 吃掉再返回 None —— 否则 token 流错位（iwlwifi/mvm/mvm.h:715）。
        if self.cur.kind == TokKind::Ident && self.peek.kind == TokKind::LParen {
            let name = self.cur.text.clone();
            if name == "__builtin_constant_p" {
                self.skip_balanced_call();
                return Some(1);
            }
            let known = matches!(
                name.as_str(),
                "__builtin_clzll"
                    | "__builtin_clz"
                    | "__builtin_ctzll"
                    | "__builtin_ctz"
                    | "__ilog2_u32"
                    | "__ilog2_u64"
            );
            if known {
                self.advance(); // 函数名
                self.advance(); // '('
                let arg = self.parse_aligned_expr(depth);
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                }
                return arg.map(|v| match name.as_str() {
                    "__builtin_clzll" => (v as u64).leading_zeros() as usize,
                    "__builtin_clz" => (v as u32).leading_zeros() as usize,
                    "__builtin_ctzll" => (v as u64).trailing_zeros() as usize,
                    "__builtin_ctz" => (v as u32).trailing_zeros() as usize,
                    // ilog2: 向下取整的二进制对数
                    _ => (usize::BITS - 1 - v.leading_zeros()) as usize,
                });
            }
            self.skip_balanced_call();
            return None;
        }
        // __alignof__(type) or __alignof__ expr
        if self.cur.kind == TokKind::KwAlignof {
            self.advance();
            if self.cur.kind == TokKind::LParen {
                self.advance();
                *depth += 1;
                let ty = self.parse_type_name();
                let al = ty.map(|t| t.align()).unwrap_or(8);
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                    *depth -= 1;
                }
                return Some(al);
            }
            return Some(8); // fallback
        }
        // 枚举常量（内核 `__aligned(1 << PWQ_SHIFT)`）。
        // 标识符在预处理后原样留下，而枚举体解析时已把值登记进
        // `enum_consts`；旧实现在这里落到「Unknown token」返回 None，
        // 再被 `(Some(l), None) => l` 折成 `1`，于是
        // `struct pool_workqueue { … } __aligned(1 << WORK_STRUCT_PWQ_SHIFT)`
        // 只剩自然对齐 4 ⇒ KMEM_CACHE 传 `.align = 8` ⇒ `init_pwq`
        // BUG_ON 触发。
        if self.cur.kind == TokKind::Ident {
            if let Some((v, _)) = self.enum_consts.get(&self.cur.text) {
                let v = *v;
                self.advance();
                return Some(v.max(1) as usize);
            }
        }
        // Numeric literal
        if self.cur.kind == TokKind::Number {
            let v = parse_int_lit(&self.cur.text);
            self.advance();
            // 返回真实值，**不要把 0 折成 1**：这是子表达式，`0` 在三目条件、
            // `8 + 0`、`?:` 的中间项里都是有意义的操作数（旧写法把 `0` 折成 1，
            // 实测 `__aligned((0) ? 32 : 64)` 得 32、`__aligned((8 + 0) ? : 64)`
            // 得 9）。「对齐值必须 ≥ 1」的兜底在各调用点做（`if v > 0`）。
            return Some(v as usize);
        }
        // Parenthesized sub-expression
        if self.cur.kind == TokKind::LParen {
            self.advance();
            *depth += 1;
            let v = self.parse_aligned_expr(depth);
            if self.cur.kind == TokKind::RParen {
                self.advance();
                *depth -= 1;
            }
            return v;
        }
        // Unknown token – skip it
        self.advance();
        None
    }

    /// 跳过 `name(...)` 的完整实参表（从函数名开始，或从 `(` 开始均可）。
    fn skip_balanced_call(&mut self) {
        if self.cur.kind == TokKind::Ident && self.peek.kind == TokKind::LParen {
            self.advance();
        }
        if self.cur.kind != TokKind::LParen {
            return;
        }
        let mut depth = 0i32;
        while self.cur.kind != TokKind::Eof {
            match self.cur.kind {
                TokKind::LParen => depth += 1,
                TokKind::RParen => {
                    depth -= 1;
                    if depth == 0 {
                        self.advance();
                        return;
                    }
                },
                _ => {},
            }
            self.advance();
        }
    }

    /// Try to parse a type name (for sizeof(type) inside attributes).
    fn parse_type_name(&mut self) -> Option<Type> {
        // Simple type keyword matching
        let base = match self.cur.text.as_str() {
            "void" => {
                self.advance();
                Some(Type::Void)
            },
            "char" => {
                self.advance();
                Some(Type::Char)
            },
            "signed" => {
                self.advance();
                if self.cur.text == "char" {
                    self.advance();
                    Some(Type::SChar)
                } else if self.cur.text == "int" || self.cur.text == "long" {
                    // signed int / signed long
                    if self.cur.text == "long" {
                        self.advance();
                        if self.cur.text == "long" {
                            self.advance();
                            Some(Type::LongLong)
                        } else {
                            Some(Type::Long)
                        }
                    } else {
                        self.advance();
                        Some(Type::Int)
                    }
                } else {
                    Some(Type::Int)
                }
            },
            "unsigned" => {
                self.advance();
                if self.cur.text == "char" {
                    self.advance();
                    Some(Type::UChar)
                } else if self.cur.text == "short" {
                    self.advance();
                    Some(Type::UShort)
                } else if self.cur.text == "long" {
                    self.advance();
                    if self.cur.text == "long" {
                        self.advance();
                        Some(Type::ULongLong)
                    } else {
                        Some(Type::ULong)
                    }
                } else if self.cur.text == "int" {
                    self.advance();
                    Some(Type::UInt)
                } else {
                    Some(Type::UInt)
                }
            },
            "short" => {
                self.advance();
                Some(Type::Short)
            },
            "int" => {
                self.advance();
                Some(Type::Int)
            },
            "long" => {
                self.advance();
                if self.cur.text == "long" {
                    self.advance();
                    Some(Type::LongLong)
                } else if self.cur.text == "double" {
                    self.advance();
                    Some(Type::LongDouble)
                } else {
                    Some(Type::Long)
                }
            },
            "__int128" | "__int128_t" => {
                self.advance();
                Some(Type::Int128)
            },
            "float" => {
                self.advance();
                Some(Type::Float)
            },
            "double" => {
                self.advance();
                Some(Type::Double)
            },
            "long" => {
                self.advance();
                Some(Type::Long)
            },
            _ => {
                // Try struct/union/enum name
                if self.cur.text == "struct" || self.cur.text == "union" || self.cur.text == "enum"
                {
                    let is_struct = self.cur.text.clone();
                    self.advance();
                    let name = self.cur.text.clone();
                    self.advance();
                    // Look up the type
                    let key = format!("{} {}", is_struct, name);
                    if let Some((fields, is_u, _align, reverse_sso, may_alias)) =
                        self.struct_defs.get(&key)
                    {
                        if *is_u {
                            Some(Type::Union(key, Arc::clone(fields), 1, *reverse_sso, *may_alias))
                        } else {
                            Some(Type::Struct(key, Arc::clone(fields), 1, *reverse_sso, *may_alias))
                        }
                    } else {
                        Some(Type::Named(key))
                    }
                } else {
                    // Try typedef name
                    let name = self.cur.text.clone();
                    if let Some(ty) = self.typedefs.get(&name).cloned() {
                        self.advance();
                        Some(self.resolve_type_latest(&ty))
                    } else {
                        None
                    }
                }
            },
        };
        // Handle pointer suffix
        let mut ty = base?;
        while self.cur.kind == TokKind::Star {
            self.advance();
            ty = Type::Ptr(Box::new(ty.into()));
        }
        Some(ty)
    }
    /// C usual arithmetic conversions: determine common type for integer binops
    ///
    /// 实现已上浮到 [`Type::usual_arith_type`] 作为全项目单一真源
    /// (C 前端 / SSA→AST 重建 / codegen 共用), 这里仅保留调用点写法。
    fn usual_arith_type(a: &Type, b: &Type) -> Type {
        a.usual_arith_type(b)
    }

    /// 该表达式是不是 **空指针常量**（C11 6.2.5p18）：值为 0 的整型常量表达式，以及
    /// 由它转成的指针类型。判据直接取自常量求值，不在这里再推一套常量折叠；
    /// 地址常量（`ConstValue::Addr`）不算「值为 0」。只给 `?:` 的 6.5.15p6 取型规则用。
    fn is_null_pointer_const(e: &Expr) -> bool {
        if !matches!(
            e.ty(),
            Type::Ptr(_)
                | Type::Array(_, _)
                | Type::Int
                | Type::UInt
                | Type::Long
                | Type::ULong
                | Type::LongLong
                | Type::ULongLong
                | Type::Short
                | Type::UShort
                | Type::Char
                | Type::SChar
                | Type::UChar
                | Type::Bool
        ) {
            return false;
        }
        matches!(
            crate::const_eval::eval_full(e, false),
            Ok(crate::const_eval::ConstValue::Int(0))
        )
    }

    /// 去除字符串字面量两端的引号
    fn strip_quotes(s: &str) -> String {
        let s = s.trim();
        if s.starts_with('"') && s.ends_with('"') && s.len() >= 2 {
            s[1..s.len() - 1].to_string()
        } else {
            s.to_string()
        }
    }
    fn decode_string_literal(s: &str) -> String {
        let mut bytes = parse_str(s);
        if bytes.last() == Some(&0) {
            bytes.pop();
        }
        String::from_utf8_lossy(&bytes).into_owned()
    }
    /// 读取一个或多个相邻字符串字面量并拼接（GCC section 等属性常见）
    fn parse_concatenated_string_lit(&mut self) -> Option<String> {
        if self.cur.kind != TokKind::StringLit {
            return None;
        }
        let mut s = Self::strip_quotes(&self.cur.text);
        self.advance();
        while self.cur.kind == TokKind::StringLit {
            s.push_str(&Self::strip_quotes(&self.cur.text));
            self.advance();
        }
        Some(s)
    }
    /// 解析 `_BitInt` 之后的 `(` 整数常量表达式 `)`，返回位宽（求值失败按 32 兜底）。
    ///
    /// C23 6.7.2p8：宽度是**整数常量表达式**。GCC 用例里出现 `_BitInt(N + 7)`
    /// （宏展开后是 `8 + 7`）、`_BitInt(sizeof(x) * 8)` 这类形态。旧实现在三个
    /// declspec 循环里各复制了一份「只认单个 Number」的读法，表达式一来就按 32
    /// 兜底并把 `+` 留在原地 —— 随后整条声明按语法错终止（torture/bitint-83.c）。
    /// 宽度在本后端只影响底层类型分档（≤8/≤16/≤32/更宽），所以求值失败不报错。
    fn parse_bitint_width(&mut self) -> u32 {
        if self.cur.kind != TokKind::LParen {
            return 32;
        }
        self.advance();
        let width = match self.parse_expr_bp(2) {
            Some(e) => crate::const_eval::eval(&e)
                .ok()
                .and_then(|v| u32::try_from(v).ok())
                .unwrap_or(32),
            None => 32,
        };
        // 兜底：把到 `)` 的残余吃掉，别把括号留给调用者（否则声明解析会在一个
        // 本该闭合的位置报错）；遇 `;`/`,`/文件尾则直接交回。
        while !matches!(
            self.cur.kind,
            TokKind::RParen | TokKind::Eof | TokKind::Semi | TokKind::Comma
        ) {
            self.advance();
        }
        if self.cur.kind == TokKind::RParen {
            self.advance();
        }
        width
    }
    /// 解析 __attribute__((...)) 并提取属性信息
    fn parse_attributes(&mut self) -> ParsedAttrs {
        let mut attrs = ParsedAttrs::default();
        while self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
            self.advance(); // __attribute__
            if self.cur.kind == TokKind::LParen {
                self.advance();
            } // (
            if self.cur.kind == TokKind::LParen {
                self.advance();
            } // (
              // 解析内部属性列表
            while self.cur.kind != TokKind::RParen && self.cur.kind != TokKind::Eof {
                let name = self.cur.text.trim_matches('_').to_string();
                match name.as_str() {
                    "section" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            if let Some(section) = self.parse_concatenated_string_lit() {
                                attrs.section = Some(section);
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    "aligned" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            // 走 `parse_aligned_expr`，别只认「第一个 Number」：内核的
                            // `__aligned(PAGE_SIZE)` / `__aligned(SMP_CACHE_BYTES)`
                            // 预处理后是 `((1UL) << 12)` 这样的常量表达式，旧的「取
                            // depth==1 上第一个数字字面量」写法会把对齐读成 1（或直接
                            // 读不到，退回自然对齐）。实测 `struct debug_store` 的
                            // `} __aligned(PAGE_SIZE);` 被算成 384 字节而不是 4096，
                            // 于是 `BUILD_BUG_ON(sizeof(struct debug_store) % PAGE_SIZE)`
                            // 被折成「断言失败」，整块留下对 `__compiletime_assert_*`
                            // 调用 ⇒ 链接期 undefined reference。
                            if let Some(v) = self.parse_aligned_value() {
                                attrs.alignment = Some(v);
                            }
                            // 兜底跳过表达式里没被消费的残余（如残缺的 `sizeof(x)`）。
                            // 必须按括号计数：直接跳到第一个 `)` 会把三元/内层括号的
                            // 那个 `)` 当成 aligned 参数的结束，剩下的 `)` 再抛给调用方
                            // （iwlwifi/mvm/mvm.h:715 的 E0004 就是这样）。
                            let mut skip_depth = 0i32;
                            while self.cur.kind != TokKind::Eof {
                                match self.cur.kind {
                                    TokKind::LParen => skip_depth += 1,
                                    TokKind::RParen => {
                                        if skip_depth == 0 {
                                            break;
                                        }
                                        skip_depth -= 1;
                                    },
                                    _ => {},
                                }
                                self.advance();
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        } else {
                            attrs.alignment = Some(16); // __attribute__((aligned)) 无参数默认16
                        }
                    },
                    "weak" => {
                        attrs.is_weak = true;
                        self.advance();
                    },
                    "visibility" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            if let Some(visibility) = self.parse_concatenated_string_lit() {
                                attrs.visibility = Some(visibility);
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    "unused" => {
                        attrs.is_unused = true;
                        self.advance();
                    },
                    "cold" => {
                        attrs.is_cold = true;
                        self.advance();
                    },
                    "noinline" => {
                        attrs.is_noinline = true;
                        self.advance();
                    },
                    "always_inline" => {
                        attrs.is_always_inline = true;
                        self.advance();
                    },
                    "noreturn" | "Noreturn" => {
                        // noreturn / __noreturn__ 接受 trim 后的形式
                        // _Noreturn 在 trim 后变成 Noreturn (单下划线不匹配)
                        // 因为 stdnoreturn.h 的 noreturn 宏会被预处理器展开为 _Noreturn
                        attrs.is_noreturn = true;
                        self.advance();
                    },
                    "cleanup" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            if self.cur.kind == TokKind::Ident {
                                attrs.cleanup_fn = Some(self.cur.text.clone());
                                self.advance();
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    "constructor" => {
                        attrs.is_constructor = true;
                        self.advance();
                        // optional priority: __attribute__((constructor(100)))
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            if self.cur.kind == TokKind::Number {
                                let v = parse_int_lit(&self.cur.text);
                                attrs.ctor_priority = Some(v as u16);
                                self.advance();
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    "destructor" => {
                        attrs.is_destructor = true;
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            if self.cur.kind == TokKind::Number {
                                let v = parse_int_lit(&self.cur.text);
                                attrs.dtor_priority = Some(v as u16);
                                self.advance();
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    "alias" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            // GCC 允许实参是任意常量表达式：`alias(("foo"))` 里的
                            // `("foo")` 是带括号的字符串常量表达式（tree-ssa/pr56727）。
                            // 旧写法只认裸字面量，碰到第二层 `(` 就地放弃，留下的
                            // `(` 让属性列表以「expected ';'」提前终止。
                            let mut depth = 0usize;
                            while self.cur.kind == TokKind::LParen {
                                self.advance();
                                depth += 1;
                            }
                            if let Some(alias) = self.parse_concatenated_string_lit() {
                                attrs.alias_name = Some(alias);
                            }
                            for _ in 0..depth {
                                if self.cur.kind == TokKind::RParen {
                                    self.advance();
                                }
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    "format" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            if self.cur.kind == TokKind::Ident {
                                attrs.format_kind = Some(self.cur.text.clone());
                                self.advance();
                            }
                            if self.cur.kind == TokKind::Comma {
                                self.advance();
                            }
                            attrs.format_string_idx = self.attr_uint_arg();
                            if self.cur.kind == TokKind::Comma {
                                self.advance();
                            }
                            attrs.format_first_arg = self.attr_uint_arg();
                            while self.cur.kind != TokKind::RParen && self.cur.kind != TokKind::Eof
                            {
                                self.advance();
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    "no_sanitize" | "no_sanitize_address" | "no_address_safety_analysis" => {
                        // __attribute__((no_sanitize("address", "undefined")))
                        // __attribute__((no_sanitize_address))
                        // __attribute__((no_address_safety_analysis))
                        if name == "no_sanitize" {
                            self.advance();
                            if self.cur.kind == TokKind::LParen {
                                self.advance();
                                while self.cur.kind != TokKind::RParen
                                    && self.cur.kind != TokKind::Eof
                                {
                                    if self.cur.kind == TokKind::StringLit {
                                        let s = Self::strip_quotes(&self.cur.text);
                                        if !s.is_empty() {
                                            attrs.no_sanitize.push(s);
                                        }
                                        self.advance();
                                    } else {
                                        self.advance();
                                    }
                                    if self.cur.kind == TokKind::Comma {
                                        self.advance();
                                    }
                                }
                                if self.cur.kind == TokKind::RParen {
                                    self.advance();
                                }
                            }
                        } else {
                            attrs.no_sanitize.push(name.clone());
                            self.advance();
                        }
                    },
                    // `noinstr` 展开成 `__attribute__((__no_sanitize_coverage__))`
                    // （include/linux/compiler-gcc.h）。内核靠它把中断入口那一段
                    // 「preempt_count 还没更新」的代码排除在 KCOV 之外；丢掉这个
                    // 属性，`__sanitizer_cov_trace_pc` 就会在硬中断里、按任务上下文
                    // 记账，KCOV 自检（`kcov_mode` 已开但 area 未建）当场空指针。
                    "no_sanitize_coverage" => {
                        attrs.no_sanitize.push("coverage".to_string());
                        self.advance();
                    },
                    "target_clones" => {
                        // __attribute__((target_clones("default,avx2,avx512f")))
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            while self.cur.kind != TokKind::RParen && self.cur.kind != TokKind::Eof
                            {
                                if self.cur.kind == TokKind::StringLit {
                                    let s = Self::strip_quotes(&self.cur.text);
                                    if !s.is_empty() {
                                        // split by comma
                                        for part in s.split(',') {
                                            let part = part.trim();
                                            if !part.is_empty() {
                                                attrs.target_clones.push(part.to_string());
                                            }
                                        }
                                    }
                                    self.advance();
                                } else {
                                    self.advance();
                                }
                                if self.cur.kind == TokKind::Comma {
                                    self.advance();
                                }
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    "copy" => {
                        // __attribute__((copy("fn"))) — 函数/变量符号别名
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            if let Some(s) = self.parse_concatenated_string_lit() {
                                attrs.copy_fn = Some(s);
                            } else if self.cur.kind == TokKind::Ident {
                                attrs.copy_fn = Some(self.cur.text.clone());
                                self.advance();
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    "returns_nonnull" => {
                        attrs.returns_nonnull = true;
                        self.advance();
                        // optional (): __attribute__((returns_nonnull))
                        if self.cur.kind == TokKind::LParen {
                            let mut depth = 0i32;
                            loop {
                                if self.cur.kind == TokKind::LParen {
                                    depth += 1;
                                } else if self.cur.kind == TokKind::RParen {
                                    depth -= 1;
                                    self.advance();
                                    if depth == 0 {
                                        break;
                                    }
                                    continue;
                                }
                                self.advance();
                                if self.cur.kind == TokKind::Eof {
                                    break;
                                }
                            }
                        }
                    },
                    "nonnull" => {
                        self.advance();
                        let mut indices = Vec::new();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            while self.cur.kind != TokKind::RParen && self.cur.kind != TokKind::Eof
                            {
                                if let Some(index) = self.attr_uint_arg() {
                                    if index > 0 {
                                        indices.push(index as usize - 1);
                                    }
                                }
                                if self.cur.kind == TokKind::Comma {
                                    self.advance();
                                }
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                        match &mut attrs.nonnull_params {
                            Some(current) if current.is_empty() => {},
                            Some(current) if indices.is_empty() => *current = Vec::new(),
                            Some(current) => current.append(&mut indices),
                            None => attrs.nonnull_params = Some(indices),
                        }
                    },
                    "retain" => {
                        attrs.is_retain = true;
                        self.advance();
                    },
                    "used" => {
                        attrs.is_used = true;
                        self.advance();
                    },
                    "flatten" => {
                        attrs.is_flatten = true;
                        self.advance();
                    },
                    "error" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            if let Some(msg) = self.parse_concatenated_string_lit() {
                                attrs.error_msg = Some(msg);
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    "warning" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            if let Some(msg) = self.parse_concatenated_string_lit() {
                                attrs.warning_msg = Some(msg);
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    "deprecated" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            if let Some(msg) = self.parse_concatenated_string_lit() {
                                attrs.deprecated_msg = Some(msg);
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    "ifunc" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            if let Some(resolver) = self.parse_concatenated_string_lit() {
                                attrs.ifunc_resolver = Some(resolver);
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    "asm_output" | "__asm_output__" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            if let Some(tmpl) = self.parse_concatenated_string_lit() {
                                attrs.asm_output_template = Some(tmpl);
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    "vector_size" | "__vector_size__" => {
                        self.advance(); // vector_size
                        if self.cur.kind == TokKind::LParen {
                            self.advance(); // (
                                            // 支持常量表达式: vector_size(8 * sizeof(int))
                            if let Some(e) = self.parse_expr_bp(2) {
                                if let Ok(v) = crate::const_eval::eval(&e) {
                                    attrs.vector_size = Some(v as usize);
                                }
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            } // )
                        }
                    },
                    // __attribute__((naked)): 不生成 prologue/epilogue
                    "naked" => {
                        attrs.is_naked = true;
                        self.advance();
                    },
                    // __attribute__((may_alias)): 类型属性，禁用 TBAA
                    "may_alias" | "__may_alias__" => {
                        attrs.may_alias = true;
                        self.advance();
                    },
                    // __attribute__((packed/__packed__))
                    "packed" => {
                        attrs.is_packed = true;
                        self.advance();
                    },
                    // __attribute__((scalar_storage_order("big-endian"|"little-endian")))
                    "scalar_storage_order" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance(); // (
                            if let Some(order) = self.parse_concatenated_string_lit() {
                                attrs.scalar_storage_order = Some(order);
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    // __attribute__((tls_model("model")))
                    // TLS 访问模型: "global-dynamic", "local-dynamic",
                    // "initial-exec", "local-exec"
                    "tls_model" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance(); // (
                            if self.cur.kind == TokKind::StringLit {
                                attrs.tls_model = Some(Self::decode_string_literal(&self.cur.text));
                                self.advance();
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance(); // )
                            }
                        }
                    },
                    // CUDA/HIP 属性拼写 (__attribute__((global)) 等形式):
                    // 只在 -fcuda / -fhip 时生效, 否则按未知属性跳过
                    "global" | "device" | "host" if self.opts.cuda || self.opts.hip => {
                        match name.as_str() {
                            "global" => attrs.is_global = true,
                            "device" => attrs.is_device = true,
                            _ => attrs.is_host = true,
                        }
                        self.advance();
                    },
                    // __attribute__((hot)): 热函数, 放入 .text.hot 段
                    "hot" => {
                        attrs.is_hot = true;
                        self.advance();
                    },
                    // __attribute__((pure)): 无副作用函数
                    "pure" => {
                        attrs.is_pure = true;
                        self.advance();
                    },
                    // __attribute__((const)): 纯函数 (不读全局内存)
                    "const" => {
                        attrs.is_const_attr = true;
                        self.advance();
                    },
                    // __attribute__((returns_twice)) / __returns_twice__:
                    // 可多次返回 (setjmp/vfork/getcontext 等)。两种拼写都要认:
                    // glibc 头在 __GNUC__>=11 时给 _setjmp 打的是 __returns_twice__
                    // (带双下划线), 只认裸名会让该属性静默失效。
                    "returns_twice" | "__returns_twice__" => {
                        attrs.returns_twice = true;
                        self.advance();
                    },
                    // __attribute__((no_instrument_function)):
                    // 禁止 profiling/fuzzer 插桩
                    "no_instrument_function" => {
                        attrs.no_instrument = true;
                        self.advance();
                    },
                    // 以下属性仅解析消费, 无 codegen 效果:
                    // noclone / noipa / nocf_check
                    "noclone" | "noipa" | "nocf_check" => {
                        self.advance();
                    },
                    // __attribute__((malloc)) 或 __attribute__((malloc (dealloc, argno))):
                    // 返回指针不别名已有内存; GCC11+ 支持带释放函数参数
                    "malloc" => {
                        attrs.is_malloc = true;
                        self.advance();
                        // 解析可选的 (dealloc_fn, argno) 参数
                        if self.cur.kind == TokKind::LParen {
                            self.advance(); // (
                                            // 第一个参数: 释放函数名 (标识符)
                            if self.cur.kind == TokKind::Ident || self.cur.kind == TokKind::Star
                            // 容错
                            {
                                attrs.malloc_dealloc = Some(self.cur.text.clone());
                                self.advance();
                            }
                            // 第二个参数: 参数序号 (数字)
                            if self.cur.kind == TokKind::Comma {
                                self.advance(); // ,
                                if self.cur.kind == TokKind::Number {
                                    attrs.malloc_dealloc_argno =
                                        Some(parse_int_lit(&self.cur.text) as u32);
                                    self.advance();
                                }
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance(); // )
                            }
                        }
                    },
                    // __attribute__((alloc_size(N[,M]))): 分配大小参数索引
                    "alloc_size" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            let mut idx1 = 0u32;
                            let mut idx2: Option<u32> = None;
                            if self.cur.kind == TokKind::Number {
                                idx1 = parse_int_lit(&self.cur.text) as u32;
                                self.advance();
                            }
                            if self.cur.kind == TokKind::Comma {
                                self.advance();
                                if self.cur.kind == TokKind::Number {
                                    idx2 = Some(parse_int_lit(&self.cur.text) as u32);
                                    self.advance();
                                }
                            }
                            attrs.alloc_size = Some((idx1, idx2));
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    // __attribute__((assume_aligned(N))): 返回指针对齐
                    // N can be a number, sizeof(type), __alignof__(type),
                    // or a simple arithmetic expression of these.
                    "assume_aligned" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            attrs.assume_aligned = self.parse_aligned_value();
                            // skip to closing RParen
                            while self.cur.kind != TokKind::RParen && self.cur.kind != TokKind::Eof
                            {
                                self.advance();
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    // __attribute__((warn_unused_result))
                    "warn_unused_result" => {
                        attrs.warn_unused_result = true;
                        self.advance();
                    },
                    // __attribute__((sentinel)): 可变参需 NULL 结尾
                    "sentinel" => {
                        attrs.is_sentinel = true;
                        self.advance();
                        // optional (N) argument
                        if self.cur.kind == TokKind::LParen {
                            let mut depth = 0i32;
                            loop {
                                if self.cur.kind == TokKind::LParen {
                                    depth += 1;
                                } else if self.cur.kind == TokKind::RParen {
                                    depth -= 1;
                                    self.advance();
                                    if depth == 0 {
                                        break;
                                    }
                                    continue;
                                }
                                self.advance();
                                if self.cur.kind == TokKind::Eof {
                                    break;
                                }
                            }
                        }
                    },
                    // __attribute__((format_arg(N)))
                    "format_arg" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            if self.cur.kind == TokKind::Number {
                                attrs.format_arg_idx = Some(parse_int_lit(&self.cur.text) as u32);
                                self.advance();
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    // __attribute__((transparent_union)): struct 字段
                    // 作为透明联合处理
                    "transparent_union" => {
                        attrs.transparent_union = true;
                        self.advance();
                    },
                    // __attribute__((externally_visible)): 阻止 LTO
                    // 将符号转为 hidden visibility
                    "externally_visible" => {
                        attrs.externally_visible = true;
                        self.advance();
                    },
                    // 以下属性仅消费, 无 codegen 效果:
                    "no_reorder" | "no_split_stack" => {
                        self.advance();
                    },
                    "optimize" | "patchable_function_entry" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            let mut depth = 0i32;
                            loop {
                                if self.cur.kind == TokKind::LParen {
                                    depth += 1;
                                } else if self.cur.kind == TokKind::RParen {
                                    depth -= 1;
                                    self.advance();
                                    if depth == 0 {
                                        break;
                                    }
                                    continue;
                                }
                                self.advance();
                                if self.cur.kind == TokKind::Eof {
                                    break;
                                }
                            }
                        }
                    },
                    // __attribute__((mode(__DI__))): 类型模式映射
                    "mode" | "__mode__" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            // 模式名可以是 __DI__/DI 等标识符
                            if self.cur.kind == TokKind::Ident {
                                attrs.mode_name = Some(self.cur.text.trim_matches('_').to_string());
                                self.advance();
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    _ => {
                        self.advance();
                        // 跳过未知属性的完整参数列表，不能把其内部右括号
                        // 误当成 __attribute__((...)) 的结束。
                        if self.cur.kind == TokKind::LParen {
                            let mut depth = 0i32;
                            loop {
                                if self.cur.kind == TokKind::LParen {
                                    depth += 1;
                                } else if self.cur.kind == TokKind::RParen {
                                    depth -= 1;
                                    self.advance();
                                    if depth == 0 {
                                        break;
                                    }
                                    continue;
                                }
                                self.advance();
                                if self.cur.kind == TokKind::Eof {
                                    break;
                                }
                            }
                        }
                    },
                }
                if self.cur.kind == TokKind::Comma {
                    self.advance();
                }
            }
            if self.cur.kind == TokKind::RParen {
                self.advance();
            } // )
            if self.cur.kind == TokKind::RParen {
                self.advance();
            } // )
        }
        attrs
    }
    /// 合并两组属性 (b 覆盖 a 中的同名字段)
    fn merge_attrs(a: ParsedAttrs, b: ParsedAttrs) -> ParsedAttrs {
        let mut r = a;
        r.merge(b);
        r
    }
    /// 解析 C23 标准属性 [[attr]]: 提取语义效果而非静默跳过
    /// 支持: [[deprecated]], [[deprecated("msg")]], [[fallthrough]],
    ///        [[nodiscard]], [[maybe_unused]], [[noreturn]],
    ///        [[unsequenced]], [[reproducible]]
    fn parse_std_attributes(&mut self) {
        while self.cur.kind == TokKind::LBracket && self.peek.kind == TokKind::LBracket {
            self.advance(); // [
            self.advance(); // [
                            // 收集属性内容
            let mut attr_text = String::new();
            let mut depth = 2i32;
            while depth > 0 && self.cur.kind != TokKind::Eof {
                if self.cur.kind == TokKind::LBracket && self.peek.kind == TokKind::LBracket {
                    depth += 2;
                    self.advance();
                    self.advance();
                    continue;
                }
                if self.cur.kind == TokKind::RBracket && self.peek.kind == TokKind::RBracket {
                    depth -= 2;
                    if depth == 0 {
                        self.advance(); // ]
                        break;
                    }
                    self.advance();
                    self.advance();
                    continue;
                }
                if !attr_text.is_empty() || self.cur.kind != TokKind::Comma {
                    attr_text.push_str(&self.cur.text);
                    attr_text.push(' ');
                }
                self.advance();
            }
            if self.cur.kind == TokKind::RBracket {
                self.advance(); // ]
            }
            // 解析已收集的属性文本并应用效果
            let attr_trimmed = attr_text.trim();
            if attr_trimmed.starts_with("deprecated") {
                // [[deprecated]] or [[deprecated("msg")]]
                let msg = if attr_trimmed.contains('(') {
                    let start = attr_trimmed.find('"').unwrap_or(0) + 1;
                    let end = attr_trimmed.rfind('"').unwrap_or(attr_trimmed.len());
                    if start <= end {
                        attr_trimmed[start..end].to_string()
                    } else {
                        String::new()
                    }
                } else {
                    String::new()
                };
                self.decl_attrs.deprecated_msg =
                    Some(if msg.is_empty() { "deprecated".to_string() } else { msg });
            } else if attr_trimmed == "fallthrough" {
                // [[fallthrough]]: 标记 switch case 有意贯穿
                // 记录属性, 用于 switch case 末尾验证
                self.decl_attrs.is_fallthrough = true;
            } else if attr_trimmed == "nodiscard" {
                // [[nodiscard]]: 返回值不应被忽略
                // 映射到 FuncDecl.is_nodiscard, 调用结果被丢弃时发射警告
                self.decl_attrs.is_nodiscard = true;
            } else if attr_trimmed == "maybe_unused" {
                // [[maybe_unused]]: 抑制未使用警告
                self.decl_attrs.is_unused = true;
            } else if attr_trimmed == "noreturn" {
                // [[noreturn]]: 函数不返回
                self.decl_attrs.is_noreturn = true;
            } else if attr_trimmed == "unsequenced" {
                // [[unsequenced]]: C23 函数无副作用且结果仅依赖参数
                // 等价于 always_inline 优化提示
                self.decl_attrs.is_always_inline = true;
            } else if attr_trimmed == "reproducible" {
                // [[reproducible]]: C23 函数结果仅依赖参数, 允许通过指针参数的副作用
                // 等价于 always_inline 优化提示
                self.decl_attrs.is_always_inline = true;
            }
        }
    }

    /// 剥离 __asm__("label"): GNU asm 标签, 不影响代码生成
    fn skip_asm_label(&mut self) -> Option<String> {
        if self.cur.kind == TokKind::Ident
            && (self.cur.text == "__asm__" || self.cur.text == "__asm" || self.cur.text == "asm")
            && self.peek.kind == TokKind::LParen
        {
            self.advance(); // asm
            self.advance(); // (
            let mut label = String::new();
            while self.cur.kind == TokKind::StringLit {
                label.push_str(&Self::decode_string_literal(&self.cur.text));
                self.advance();
            }
            if label.is_empty() {
                if self.cur.kind == TokKind::Ident {
                    // 宏尚未展开为字符串: asm(__ASM_FORM_RAW) / asm(rsp)
                    label = self.cur.text.clone();
                    self.advance();
                } else {
                    // 复杂实参 (如 __stringify(rsp)): 跳过平衡括号
                    let mut depth = 1i32;
                    while depth > 0 && self.cur.kind != TokKind::Eof {
                        if self.cur.kind == TokKind::LParen {
                            depth += 1;
                        }
                        if self.cur.kind == TokKind::RParen {
                            depth -= 1;
                            if depth == 0 {
                                self.advance();
                                break;
                            }
                        }
                        self.advance();
                    }
                }
            }
            if self.cur.kind == TokKind::RParen {
                self.advance();
            }
            return Some(label);
        }
        None
    }

    fn skip_post_decl_modifiers(&mut self) -> ParsedAttrs {
        let mut attrs = ParsedAttrs::default();
        loop {
            if let Some(label) = self.skip_asm_label() {
                attrs.asm_label = Some(label);
                continue;
            }
            if self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
                attrs = Self::merge_attrs(attrs, self.parse_attributes());
                continue;
            }
            break;
        }
        attrs
    }

    fn note_implicit_function_call(&mut self, name: &Ident) {
        if self.locals.contains_key(&name.name)
            || self.globals.contains_key(&name.name)
            || self.typedefs.contains_key(&name.name)
            || self.enum_consts.contains_key(&name.name)
            || name.name.starts_with("__builtin_")
            || name.name.starts_with("__atomic_")
            || name.name.starts_with("__sync_")
            || name.name.starts_with("__compiletime_assert_")
        {
            return;
        }
        if self.opts.allow_implicit_function_decl {
            if self.opts.warn_implicit_decl {
                self.diags.push(
                    Diagnostic::warn(
                        "W1000",
                        format!("implicit declaration of '{}' (assumed int)", name.name),
                        name.span.clone(),
                    )
                    .with_hint("add a declaration before use"),
                );
            }
        } else {
            self.diags.push(
                Diagnostic::err(
                    "E0017",
                    format!("implicit declaration of function '{}'", name.name),
                    name.span.clone(),
                )
                .with_hint("declare the function before use or pass -fpermissive"),
            );
        }
    }

    fn lookup_ident_type(&self, name: &str) -> Type {
        // 变量/函数/typedef 的登记类型同样是声明时的冻结副本, 可能带着当时的
        // 前向声明占位 (`struct S *tbl[4];` 早于 `struct S{...}`): 与
        // `type_of_member` 同源, 取出时按 `struct_defs` 的最新定义回填, 否则
        // `tbl[2]` 的元素步长取 0 (下标不乘元素大小)。
        if let Some(ty) = self.locals.get(name) {
            return self.resolve_type_latest_deep(ty);
        }
        if let Some(ty) = self.globals.get(name) {
            return self.resolve_type_latest_deep(ty);
        }
        if let Some(ty) = self.typedefs.get(name) {
            return self.resolve_type_latest_deep(ty);
        }
        int_t()
    }

    fn call_result_type(&self, callee: &Expr) -> Type {
        // __builtin_fma returns double, __builtin_fmaf returns float, __builtin_fmal returns long double
        if let Expr::Ident { name, .. } = callee {
            // 扩展浮点 (_FloatN/_FloatNx) 内建: 按 fN/fNx 宽度后缀决定返回类型.
            // 分类谓词 (isnan/isinf/...) 与整数返回数学函数 (ilogb/llrint/...)
            // 返回 int, 其余返回降级后的基础浮点类型 (float/double/long double).
            if let Some((stem, base)) = Self::float_builtin_suffix(name.name.as_str()) {
                if Self::is_float_predicate_stem(stem.as_str()) {
                    return int_t();
                }
                if let Some(t) = Self::int_math_result_type(stem.as_str()) {
                    return t;
                }
                return base;
            }
            // libm 数学内建的统一判据：`__builtin_<name>[f|l]` 的返回类型。
            // 这里覆盖的范围比下面的手写 match 宽得多（acos/exp2/nearbyint/
            // hypot/ldexp/cabs/cimag/csqrt/...）；手写 match 里已有的条目值
            // 与本表一致，谁先命中都得到同一结果。缺了这条判据时，未登记的
            // 数学内建会走 W1015「assuming int」，浮点结果被当整数搬运/截断
            // —— `tree-ssa/ldexp.c` 的 `ldexp` 就是因此静默算错。
            // 名字表与 codegen 的 libm 转发共用 `crate::libm_builtins`，
            // 不允许两边各写一份（曾经 fmod 只有一处登记，半程报错半程算错）。
            if let Some(t) = crate::libm_builtins::result_type(name.name.as_str()) {
                return t;
            }
            match name.name.as_str() {
                "__builtin_fma" => return Type::Double,
                "__builtin_fmaf" => return Type::Float,
                "__builtin_fmal" => return Type::LongDouble,
                // NaN / 无穷常量内建: 返回对应宽度的实浮点。
                // 缺这些臂时 `callee.ty()` 对未声明内置退化成 int, 赋值处会多插
                // 一条 cvtsi2sd, 把内建已装进 xmm0 的位模式覆写成 (double)垃圾
                // —— `__builtin_inf()` / `__builtin_nan("")` 因此都产有限值
                // (n==n 为 1、i>1e308 为 0), iseqsig/nan 类测试随之 abort。
                // fN 后缀变体 (nanf32/inff64x/...) 已由上面的
                // `float_builtin_suffix` 程序化覆盖, 这里只补无后缀与传统 f/l。
                "__builtin_nan" | "__builtin_nans" | "__builtin_inf"
                | "__builtin_huge_val" => return Type::Double,
                "__builtin_nanf" | "__builtin_nansf" | "__builtin_inff"
                | "__builtin_huge_valf" => return Type::Float,
                "__builtin_nanl" | "__builtin_nansl" | "__builtin_infl"
                | "__builtin_huge_vall" => return Type::LongDouble,
                // 数学函数
                "__builtin_sqrtf" | "__builtin_ceilf" | "__builtin_floorf" |
                "__builtin_roundf" | "__builtin_truncf" |
                "__builtin_fminf" | "__builtin_fmaxf" => return Type::Float,
                "__builtin_sqrt" | "__builtin_ceil" | "__builtin_floor" |
                "__builtin_round" | "__builtin_trunc" |
                "__builtin_fmin" | "__builtin_fmax" => return Type::Double,
                "__builtin_sqrtl" | "__builtin_ceill" | "__builtin_floorl" |
                "__builtin_roundl" | "__builtin_truncl" |
                "__builtin_fminl" | "__builtin_fmaxl" |
                "__builtin_powl" | "__builtin_logl" | "__builtin_expl" |
                "__builtin_sinl" => return Type::LongDouble,
                "__builtin_pow" | "__builtin_powf" |
                "__builtin_powi" |
                "__builtin_log" | "__builtin_logf" |
                "__builtin_exp" | "__builtin_expf" |
                "__builtin_sin" | "__builtin_sinf" => return Type::Double,
                // __builtin_powif/powil: 整数指数幂的 float/long double 变体
                "__builtin_powif" => return Type::Float,
                "__builtin_powil" => return Type::LongDouble,
                // 复数函数
                "__builtin_cpow" | "__builtin_cpowf" | "__builtin_cpowl" |
                "__builtin_cexpi" | "__builtin_cexpif" | "__builtin_cexpil" |
                // __builtin_conj/conjf/conjl: 复数共轭, 返回同精度复数
                "__builtin_conj" | "__builtin_conjf" | "__builtin_conjl" => {
                    return Type::Complex(Box::new(
                        if name.name.ends_with('l') { Type::LongDouble.into() }
                        else if name.name.ends_with('f') { Type::Float.into() }
                        else { Type::Double.into() }
                    ))
                }
                // 内存/指针函数
                "__builtin_memchr" | "__builtin_stack_save" | "__builtin_stack_restore" |
                "__builtin_alloca" | "__builtin_alloca_with_align" |
                // 分配器返回 void*: 缺这些臂会把返回值当 int, 指针高位被截掉
                // (pr52402: `char *p = __builtin_malloc(...)` 得 32 位残值)。
                "__builtin_malloc" | "__builtin_calloc" | "__builtin_realloc" |
                "__builtin_aligned_alloc" | "__builtin_assume_aligned" |
                "__builtin_apply_args" | "__builtin_apply" | "__builtin_return" => {
                    return Type::Ptr(Box::new(Type::Void.into()))
                }
                // __builtin_imaxabs 返回 intmax_t（x86_64 即 long）
                "__builtin_imaxabs" => return long_t(),
                // 返回 int 的 builtin
                "__builtin_va_arg_pack" | "__builtin_memcmp_eq" |
                "__builtin_setjmp" | "__builtin_clz" | "__builtin_ctz" |
                "__builtin_clzl" | "__builtin_ctzl" |
                "__builtin_clzll" | "__builtin_ctzll" |
                "__builtin_popcount" | "__builtin_popcountl" | "__builtin_popcountll" |
                "__builtin_ilogb" | "__builtin_ilogbf" | "__builtin_ilogbl" |
                "__builtin_iseqsig" | "__builtin_iseqsigf" | "__builtin_iseqsigl" |
                "__builtin_isinf_sign" | "__builtin_isinf_signf" |
                "__builtin_isinf_signl" | "__builtin_iscntrl" |
                "__builtin_add_overflow_p" | "__builtin_sub_overflow_p" |
                "__builtin_clzg" | "__builtin_ctzg" |
                "__builtin_va_arg_pack_len" |
                "__builtin___snprintf_chk" | "__builtin_memcmp" |
                "__builtin_strncmp" | "__builtin_strncasecmp" |
                "__builtin_ffs" | "__builtin_ffsl" | "__builtin_ffsll" |
                "__builtin_parity" | "__builtin_parityl" | "__builtin_parityll" |
                "__builtin_clrsb" | "__builtin_clrsbl" | "__builtin_clrsbll" |
                "__builtin_printf" | "__builtin_fprintf" |
                "__builtin_snprintf" | "__builtin_vsnprintf" |
                "__builtin_sprintf" |
                "__builtin_abs" | "__builtin_labs" | "__builtin_llabs" |
                "__builtin_mul_overflow_p" |
                "__builtin_add_overflow" | "__builtin_sub_overflow" | "__builtin_mul_overflow" => {
                    return int_t()
                }
                // 返回 size_t 的 builtin
                // `__builtin_dynamic_object_size` 与 `__builtin_object_size` 同型：
                // 内核 `include/linux/compiler*.h` 里 `__compiletime_assert`/`__counted_by`
                // 系把它当 `size_t` 用（`arch/x86/coco/sev/core.c` 实测），漏列会让
                // 64 位结果被当 int 截断，且每次调用报一条 W1015。
                "__builtin_object_size" | "__builtin_dynamic_object_size" | "__builtin_strlen" => {
                    return Type::ULong
                }
                // 返回 uint32_t 的 CRC-32 续算族
                "__builtin_crc32_data8" | "__builtin_crc32_data16" | "__builtin_crc32_data32"
                | "__builtin_crc32_data64" => return Type::UInt,
                // 返回 float 的 builtin
                "__builtin_modff" | "__builtin_fmodf" |
                "__builtin_fabsf" |
                "__builtin_copysignf" => {
                    return Type::Float
                }
                // 返回 double 的 builtin
                "__builtin_copysign" | "__builtin_modf" |
                "__builtin_fabs" => {
                    return Type::Double
                }
                // 返回 long double 的 builtin
                "__builtin_modfl" | "__builtin_fmodl" |
                "__builtin_fabsl" |
                "__builtin_copysignl" => {
                    return Type::LongDouble
                }
                // 返回 void* 的 builtin
                "__builtin_memcpy" | "__builtin_memset" | "__builtin_memmove" |
                "__builtin_mempcpy" |
                "__builtin_return_address" | "__builtin_frame_address" => {
                    return Type::Ptr(Box::new(Type::Void.into()))
                }
                // 返回 char* 的 builtin
                "__builtin_strdup" | "__builtin_strndup" |
                "__builtin_stpncpy" | "__builtin_strncat" | "__builtin_strncpy" |
                "__builtin_strcat" |
                "__builtin_strcpy" | "__builtin_stpcpy" => {
                    return Type::Ptr(Box::new(Type::Char.into()))
                }
                // 返回 void 的 builtin (无返回值, 不需要警告)
                "__builtin_va_end" | "__builtin_clear_padding" |
                "__builtin___clear_cache" | "__builtin_abort" |
                "__builtin_exit" | "__builtin_unwind_init" | "__builtin_longjmp" |
                "__builtin_va_start" => return Type::Void,
                // 返回 long 的 builtin
                "__builtin_expect" => return Type::Long,
                // 返回 unsigned 的 builtin
                "__builtin_bswap16" | "__builtin_bswap32" => return Type::UInt,
                "__builtin_bswap64" => return Type::ULong,
                // GCC 14: uint128_t __builtin_bswap128 (uint128_t)
                "__builtin_bswap128" => return Type::UInt128,
                // Vector 操作 (返回类型依赖参数, 暂时返回 int)
                "__builtin_shufflevector" | "__builtin_convertvector" => return int_t(),
                _ => {}
            }
        }

        match callee.ty() {
            Type::Func(ret, _) => ret.base.clone(),
            Type::Ptr(inner) => match inner.base {
                Type::Func(ret, _) => ret.base.clone(),
                ref other => other.clone(),
            },
            other => other,
        }
    }

    /// `__builtin_tgmath(funcs..., args...)` 的解析期分派。
    ///
    /// 候选函数占前缀（函数声明或 `__builtin_*` 数学名），尾部实参按
    /// “通常算术转换”合成选择类型（纯整型 → double）；再挑参数类型匹配的
    /// 候选，退化成普通调用。dcc 把 `_Float16/_Float32` 退化为 float、
    /// `_Float32x/_Float64` 退化为 double，同宽度的两个候选无法区分，
    /// 此时取列表中第一个同宽度者（GCC 的 `_FloatN` 精确定位测试依赖
    /// 原始类型拼写，这一层退化是已知边界）。
    fn lower_builtin_tgmath(&mut self, args: Vec<Expr>, sp: Span) -> Expr {
        // 1. 前缀候选: 函数类型 / `__builtin_*` 数学内建名。
        let mut nfunc = 0usize;
        while nfunc < args.len() {
            if Self::func_sig(&args[nfunc].ty()).is_some() {
                nfunc += 1;
                continue;
            }
            if let Expr::Ident { name, .. } = &args[nfunc] {
                if name.name.starts_with("__builtin_") {
                    nfunc += 1;
                    continue;
                }
            }
            break;
        }
        if nfunc == 0 || nfunc == args.len() {
            self.diags.push(Diagnostic::err(
                "E0018",
                "__builtin_tgmath needs leading function candidates and trailing arguments",
                sp.clone(),
            ));
            return Expr::Int {
                v: 0,
                span: sp,
                ty: int_t(),
            };
        }
        // 2. 选择类型: 尾部实参按算术转换合并; 纯整型落到 double。
        let (mut rank, mut cplx) = (0u8, false);
        for a in &args[nfunc..] {
            let (r, c) = Self::tgmath_class(&a.ty());
            rank = rank.max(r);
            cplx |= c;
        }
        if rank == 0 {
            rank = 2;
            cplx = false;
        }
        // 3. 候选匹配: 先按 (等级, 复数性), 再退到同等级, 最后 double。
        let mut chosen = None;
        let mut same_rank = None;
        let mut dbl = None;
        for i in 0..nfunc {
            let prm = Self::tgmath_candidate_param(&args[i]);
            if prm == (rank, cplx) {
                chosen = Some(i);
                break;
            }
            if prm.0 == rank && same_rank.is_none() {
                same_rank = Some(i);
            }
            if prm == (2, false) && dbl.is_none() {
                dbl = Some(i);
            }
        }
        let idx = chosen.or(same_rank).or(dbl).unwrap_or(0);
        let ret = Self::func_sig(&args[idx].ty())
            .map(|(r, _)| r)
            .unwrap_or_else(|| self.call_result_type(&args[idx]));
        Expr::Call {
            callee: Box::new(args[idx].clone()),
            args: args[nfunc..].to_vec(),
            span: sp,
            ty: ret,
        }
    }

    /// 函数类型 → (返回类型, 参数类型表)。
    fn func_sig(t: &Type) -> Option<(Type, Vec<QualType>)> {
        match t {
            Type::Func(ret, params) => Some((ret.base.clone(), params.clone())),
            Type::Ptr(inner) => match &inner.base {
                Type::Func(ret, params) => Some((ret.base.clone(), params.clone())),
                _ => None,
            },
            _ => None,
        }
    }

    /// tgmath 候选取参类型: 函数声明取首参; 未声明的 `__builtin_*`
    /// 数学内建按名字后缀推（f→float, l→long double, fN/fNx→基础类型）。
    fn tgmath_candidate_param(e: &Expr) -> (u8, bool) {
        if let Some((_, params)) = Self::func_sig(&e.ty()) {
            if let Some(p) = params.first() {
                return Self::tgmath_class(&p.base);
            }
        }
        if let Expr::Ident { name, .. } = e {
            // fN/fNx 后缀先于裸 f/l 判断（f128 不能当成 f 后缀）。
            if let Some((_, base)) = Self::float_builtin_suffix(&name.name) {
                return Self::tgmath_class(&base);
            }
            let bare = name.name.strip_prefix("__builtin_").unwrap_or(&name.name);
            if bare.ends_with('f') && bare.len() > 1 {
                return (1, false);
            }
            if bare.ends_with('l') && bare.len() > 1 {
                return (3, false);
            }
        }
        (2, false)
    }

    /// (等级, 是否复数): 0=整型/指针, 1=float, 2=double, 3=long double, 4=binary128。
    fn tgmath_class(t: &Type) -> (u8, bool) {
        match t {
            Type::Float => (1, false),
            Type::Double => (2, false),
            Type::LongDouble => (3, false),
            Type::Float128 => (4, false),
            Type::Complex(inner) => {
                let (r, _) = Self::tgmath_class(&inner.base);
                (if r == 0 { 2 } else { r }, true)
            },
            Type::Imaginary(inner) => {
                let (r, _) = Self::tgmath_class(&inner.base);
                (if r == 0 { 2 } else { r }, true)
            },
            _ => (0, false),
        }
    }

    /// 扩展浮点 (_FloatN/_FloatNx) 内建的 fN/fNx 宽度后缀 → (stem, 降级基础浮点类型).
    /// 仅识别宽度后缀 (f16/f32/f32x/f64/f64x/f128/f128x), 不含传统 f/l 后缀
    /// (后者已由 `call_result_type` 的显式分支覆盖). 用于程序化解析 `__builtin_*`
    /// 返回类型与 libm 转发名, 避免为每个 fN 变体逐一枚举.
    fn float_builtin_suffix(name: &str) -> Option<(String, Type)> {
        let n = name.strip_prefix("__builtin_")?;
        // 'q' 后缀 = binary128（GCC 的 __builtin_nanq / __builtin_nansq /
        // __builtin_infq / __builtin_huge_valq，与 f128 变体同义）。
        // 只认 NaN/Inf 家族：其余 'q' 结尾的名字（如 __builtin_sqrtq）
        // 不是 GCC 内建，不能被当成 binary128 内建。
        if let Some(stem) = n.strip_suffix('q') {
            if matches!(stem, "nan" | "nans" | "inf" | "huge_val") {
                return Some((stem.to_string(), Type::Float128));
            }
            return None;
        }
        // 顺序敏感: 长后缀 (f32x/f64x/f128x) 必须先于其短前缀 (f32/f64/f128).
        let pairs: &[(&str, Type)] = &[
            ("f16", Type::Float),
            // _Float32x 在 x86-64 上是 binary64, 与 parse_type_mode 的
            // `_Float32x → Type::Double` 退化映射保持一致 (旧值 LongDouble
            // 会让 _Float32x 内建的返回类型/转发宽度全部错一档)。
            ("f32x", Type::Double),
            // f128/f128x = binary128 → 与 parse_type_mode 的
            // `_Float128/_Float128x/__float128 → Type::Float128` 保持一致。
            // 旧值 LongDouble 会让 `__builtin_nanf128` 只产出 8 字节 double
            // 位型 (高半是垃圾), 且 libm 转发落到 long double 通道。
            ("f128x", Type::Float128),
            ("f32", Type::Float),
            ("f64x", Type::LongDouble),
            ("f128", Type::Float128),
            ("f64", Type::Double),
        ];
        for (s, t) in pairs {
            if let Some(stem) = n.strip_suffix(s) {
                return Some((stem.to_string(), t.clone()));
            }
        }
        None
    }

    /// 分类谓词: 返回 int (无论精度后缀).
    fn is_float_predicate_stem(stem: &str) -> bool {
        matches!(
            stem,
            "isnan"
                | "isnormal"
                | "isinf"
                | "isinf_sign"
                | "isfinite"
                | "isunordered"
                | "fpclassify"
                | "isgreater"
                | "isgreaterequal"
                | "isless"
                | "islessequal"
                | "islessgreater"
                | "iseqsig"
                | "signbit"
                | "issignaling"
                | "issubnormal"
                | "iscanonical"
                | "iszero"
        )
    }

    /// 整数返回的数学内建 → 正确的整数类型 (结果在 rax, 非浮点寄存器).
    /// ilogb→int, lrint/lround→long, llrint/llround→long long.
    fn int_math_result_type(stem: &str) -> Option<Type> {
        match stem {
            "ilogb" => Some(Type::Int),
            "lrint" | "lround" => Some(Type::Long),
            "llrint" | "llround" => Some(Type::LongLong),
            _ => None,
        }
    }

    fn type_of_member(&self, base: &Expr, field: &Ident, is_arrow: bool) -> Type {
        let aggregate = if is_arrow {
            match base.ty() {
                Type::Ptr(inner) => inner.base.clone(),
                // `p->f` 的 p 也可以是**数组**成员（`struct S a[3]; a->f` ≡ `(*a).f`，
                // 数组退化成首元素指针）。codegen 查字段用的 `member_target_ty` 同样展开
                // 数组，这里不展开就落在 `_ => int_t()` 上 ⇒ 成员类型被抹成 `int`：
                // `a->z = ptr` 的赋值右值会按 4 字节符号扩展截断（sqlite open_db 崩溃根因）。
                Type::Array(elem, _) => elem.base.clone(),
                other => other,
            }
        } else {
            base.ty()
        };
        match aggregate {
            // 第 4 位是 `reverse_sso`（`scalar_storage_order`）：成员类型的
            // 推导与字节序无关，不能把 SSO 结构体排斥在外 —— 旧写法只接
            // `false`，SSO 结构体的每个成员都被抹成 `int`（后续赋值按 4 字节
            // 截断：实测 `char *p` 字段只写入低 32 位）。
            Type::Struct(ref name, ref fields, _, _, _)
            | Type::Union(ref name, ref fields, _, false, _) => {
                // 仅当嵌入字段为空（前向声明）时才查 struct_defs；
                // 匿名 struct 名同为 ""，不能覆盖已嵌入的正确字段。
                let resolved = if fields.is_empty() {
                    self.struct_defs
                        .get(name)
                        .map(|(f, _, _, _, _)| f.as_ref())
                        .unwrap_or(fields.as_ref())
                } else {
                    fields.as_ref()
                };
                find_field(resolved, &field.name)
                    .map(|(found, _)| {
                        // 字段类型是声明时冻结进 `Field.ty` 的旧副本, 里面可能
                        // 还带着该 struct 当时的前向声明占位 (`Mem *aMem` 早于
                        // `struct sqlite3_value{...}`), 取出时按最新定义回填。
                        let ty = self.resolve_type_latest_deep(&found.ty);
                        if let Some(bw) = found.bit_width {
                            // C11 6.3.1.1: bit-field integer promotion.
                            // If int can represent all values → int.
                            // Else if unsigned int can → unsigned int.
                            // Else → original type.
                            let is_unsigned = matches!(
                                ty,
                                Type::UInt
                                    | Type::ULong
                                    | Type::ULongLong
                                    | Type::UShort
                                    | Type::UChar
                                    | Type::Bool
                            );
                            if is_unsigned {
                                if bw <= 31 {
                                    Type::Int
                                } else if bw <= 32 {
                                    Type::UInt
                                } else {
                                    ty
                                }
                            } else if bw <= 32 {
                                Type::Int
                            } else {
                                ty
                            }
                        } else {
                            ty
                        }
                    })
                    .unwrap_or_else(int_t)
            },
            _ => int_t(),
        }
    }

    fn index_result_type(base: &Expr) -> Type {
        match base.ty() {
            Type::Ptr(inner) | Type::Array(inner, _) => inner.base.clone(),
            Type::Vector(inner, _) => inner.base.clone(),
            _ => int_t(),
        }
    }

    /// 探测 `asm [qualifiers]* goto` 而不消耗 token
    fn probe_asm_goto(&mut self) -> bool {
        if !matches!(self.cur.text.as_str(), "__asm__" | "__asm" | "asm") {
            return false;
        }
        let bm = self.bookmark();
        self.advance();
        self.skip_asm_qualifiers();
        let is_goto = self.cur.kind == TokKind::KwGoto
            || (self.cur.kind == TokKind::Ident && self.cur.text == "goto");
        self.restore(bm);
        is_goto
    }

    /// 跳过 asm/__asm__ 与括号之间的限定符（volatile、inline 等）
    /// 返回是否包含 volatile 限定符
    fn skip_asm_qualifiers(&mut self) -> bool {
        let mut is_volatile = false;
        loop {
            match self.cur.kind {
                TokKind::KwVolatile | TokKind::KwConst => {
                    is_volatile = true;
                    self.advance();
                },
                TokKind::KwInline => {
                    self.advance();
                },
                TokKind::Ident
                    if matches!(
                        self.cur.text.as_str(),
                        "__volatile__"
                            | "__volatile"
                            | "__const__"
                            | "__const"
                            | "__inline__"
                            | "__inline"
                            | "inline"
                    ) =>
                {
                    if self.cur.text == "__volatile__"
                        || self.cur.text == "__volatile"
                        || self.cur.text == "__const__"
                        || self.cur.text == "__const"
                    {
                        is_volatile = true;
                    }
                    self.advance();
                },
                _ => break,
            }
        }
        is_volatile
    }

    /// 解析内联汇编表达式: asm("..." : outs : ins : clobbers)
    fn parse_asm_expr(&mut self, sp: Span, is_volatile: bool) -> Option<Expr> {
        if self.cur.kind == TokKind::LParen {
            self.advance();
        } else {
            self.err_here(
                "E0001",
                "expected '(' after asm",
                Some("asm requires parentheses: asm(\"instructions\" : ...)"),
            );
            return None;
        }
        let mut asm_str = String::new();
        while self.cur.kind == TokKind::StringLit {
            asm_str.push_str(&Self::decode_string_literal(&self.cur.text));
            self.advance();
        }
        let mut outputs = vec![];
        let mut output_names = vec![];
        let mut output_constraints = vec![];
        let mut inputs = vec![];
        let mut input_names = vec![];
        let mut input_constraints = vec![];
        let mut clobbers = vec![];
        if self.cur.kind == TokKind::Colon {
            self.advance();
            let (o, n, c) = self.parse_asm_operand_list();
            outputs = o;
            output_names = n;
            output_constraints = c;
        }
        if self.cur.kind == TokKind::Colon {
            self.advance();
            let (o, n, c) = self.parse_asm_operand_list();
            inputs = o;
            input_names = n;
            input_constraints = c;
        }
        if self.cur.kind == TokKind::Colon {
            self.advance();
            clobbers = self.parse_asm_clobber_list();
        }
        if self.cur.kind == TokKind::RParen {
            self.advance();
        }
        self.validate_asm_semantics(
            &asm_str,
            &outputs,
            &output_names,
            &output_constraints,
            &inputs,
            &input_names,
            &input_constraints,
            &sp,
        );
        Some(Expr::AsmExpr {
            asm_str,
            outputs,
            output_names,
            output_constraints,
            inputs,
            input_names,
            input_constraints,
            clobbers,
            volatile: is_volatile,
            span: sp,
            ty: Type::Void,
        })
    }
    /// 解析 asm 操作数列表 (逗号分隔的表达式, 到冒号或右括号结束)
    fn parse_asm_operand_list(&mut self) -> (Vec<Expr>, Vec<Option<String>>, Vec<String>) {
        let mut ops = vec![];
        let mut names = vec![];
        let mut constraints = vec![];
        while self.cur.kind != TokKind::Colon
            && self.cur.kind != TokKind::RParen
            && self.cur.kind != TokKind::Eof
        {
            let name = if self.cur.kind == TokKind::LBracket {
                self.advance();
                let mut n = String::new();
                while self.cur.kind != TokKind::RBracket && self.cur.kind != TokKind::Eof {
                    if !n.is_empty() {
                        n.push(' ');
                    }
                    n.push_str(&self.cur.text);
                    self.advance();
                }
                if self.cur.kind == TokKind::RBracket {
                    self.advance();
                }
                Some(n.trim().to_string())
            } else {
                None
            };
            names.push(name);
            // GCC 约束字符串，实际表达式位于随后的括号中。
            // 相邻字符串字面量按 C 语义拼接：内核 `__pcpu_reg_8(mod, x)` 展开成
            // `"=" "r" (pfo_val__)`，只取第一个字面量会把 `"r"` 当成函数名、
            // 把输出左值解析成 `Call{callee:"r"}` —— 非 Ident 左值让写回静默丢弃，
            // `this_cpu_read()` 于是读到从未写过的栈槽（内核早期启动实测）。
            let mut constraint = String::new();
            while self.cur.kind == TokKind::StringLit {
                constraint.push_str(&Self::decode_string_literal(&self.cur.text));
                self.advance();
            }
            constraints.push(constraint);
            let expr = if self.cur.kind == TokKind::LParen {
                self.advance();
                let e = self.parse_expr_bp(2);
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                }
                e
            } else {
                self.parse_expr_bp(2)
            };
            if let Some(e) = expr {
                ops.push(e);
            } else {
                break;
            }
            if self.cur.kind == TokKind::Comma {
                self.advance();
            }
        }
        (ops, names, constraints)
    }
    /// 解析 asm clobber 列表 (逗号分隔的字符串)
    fn parse_asm_clobber_list(&mut self) -> Vec<String> {
        let mut clobbers = vec![];
        while self.cur.kind != TokKind::Colon
            && self.cur.kind != TokKind::RParen
            && self.cur.kind != TokKind::Eof
        {
            clobbers.push(Self::strip_quotes(&self.cur.text));
            self.advance();
            if self.cur.kind == TokKind::Comma {
                self.advance();
            }
        }
        clobbers
    }
    /// 解析 asm goto label 列表 (逗号分隔的标识符)
    fn parse_asm_label_list(&mut self) -> Vec<Ident> {
        let mut labels = vec![];
        while self.cur.kind != TokKind::RParen && self.cur.kind != TokKind::Eof {
            if let Some(id) = self.parse_ident() {
                labels.push(id);
            }
            if self.cur.kind == TokKind::Comma {
                self.advance();
            }
        }
        labels
    }

    /// 验证 asm goto 模板中的 `%lN` / `%l[name]` 标签引用。
    ///
    /// 这些诊断必须保持 warning: Linux 内核等代码可能通过配置或
    /// 宏展开产生暂不可解析的 asm goto 标签引用，dcc 应继续解析。
    fn validate_asm_goto_labels(&mut self, asm_str: &str, goto_labels: &[Ident], op_count: usize) {
        use std::collections::HashSet;

        let label_names: HashSet<&str> = goto_labels.iter().map(|l| l.name.as_str()).collect();
        let label_count = goto_labels.len();
        let mut pos = 0;
        let bytes = asm_str.as_bytes();

        while pos < bytes.len() {
            if bytes[pos] != b'%' {
                pos += 1;
                continue;
            }

            pos += 1;
            if pos >= bytes.len() {
                break;
            }
            if bytes[pos] == b'%' {
                pos += 1;
                continue;
            }
            if bytes[pos] != b'l' {
                pos += 1;
                continue;
            }

            pos += 1;
            if pos < bytes.len() && bytes[pos] == b'[' {
                // %l[name]: 命名标签引用
                pos += 1;
                let start = pos;
                while pos < bytes.len() && bytes[pos] != b']' {
                    pos += 1;
                }
                let name = &asm_str[start..pos];
                if pos < bytes.len() {
                    pos += 1; // skip ']'
                }
                if !name.is_empty() && !label_names.contains(name) {
                    self.warn_here(
                        "W0004",
                        format!(
                            "asm goto references label '{}' which is not in the label list",
                            name
                        ),
                        Some("add the label to the goto label list"),
                    );
                }
            } else if pos < bytes.len() && bytes[pos].is_ascii_digit() {
                // %lN: 数字标签引用。支持 dcc 历史兼容的 label-local
                // 索引 N，也支持 GCC 的全操作数索引 op_count + N。
                let start = pos;
                while pos < bytes.len() && bytes[pos].is_ascii_digit() {
                    pos += 1;
                }
                let idx_text = &asm_str[start..pos];
                let in_range = idx_text.parse::<usize>().ok().is_some_and(|n| {
                    n < label_count || n.checked_sub(op_count).is_some_and(|i| i < label_count)
                });
                if !in_range {
                    self.warn_here(
                        "W0004",
                        format!(
                            "asm goto references label index {} which is out of range (have {} labels)",
                            idx_text, label_count
                        ),
                        Some("check the label index or add missing labels"),
                    );
                }
            }
        }
    }

    /// 解析 GCC asm 约束前缀 (= 输出, + 读写, & early-clobber)
    /// 返回 (is_output, is_inout, early_clobber, match_digit)
    /// match_digit: Some(n) 表示 "与第 n 个操作数共用寄存器", None 表示无
    fn parse_asm_constraint_flags(constraint: &str) -> (bool, bool, bool, Option<u32>) {
        let mut is_output = false;
        let mut is_inout = false;
        let mut early = false;
        let mut match_digit: Option<u32> = None;
        let mut s = constraint.trim();
        while !s.is_empty() {
            match s.chars().next() {
                Some('=') => {
                    is_output = true;
                    s = &s[1..];
                },
                Some('+') => {
                    is_output = true;
                    is_inout = true;
                    s = &s[1..];
                },
                Some('&') => {
                    early = true;
                    s = &s[1..];
                },
                Some('%') => {
                    s = &s[1..];
                },
                Some(c) if c.is_ascii_digit() => {
                    let mut val: u32 = 0;
                    while let Some(d) = s.chars().next() {
                        if !d.is_ascii_digit() {
                            break;
                        }
                        val = val.wrapping_mul(10).wrapping_add(d.to_digit(10).unwrap());
                        s = &s[1..];
                    }
                    match_digit = Some(val);
                },
                _ => break,
            }
        }
        (is_output, is_inout, early, match_digit)
    }

    /// 验证 asm 操作数的语义约束 (约束前缀、重名、类型匹配、占位符数量)
    #[allow(clippy::too_many_arguments)]
    fn validate_asm_semantics(
        &mut self,
        asm_str: &str,
        outputs: &[Expr],
        output_names: &[Option<String>],
        output_constraints: &[String],
        inputs: &[Expr],
        input_names: &[Option<String>],
        input_constraints: &[String],
        sp: &Span,
    ) {
        use std::collections::HashSet;
        let output_count = outputs.len();
        let total_ops = output_count + inputs.len();

        // 0.0 约束数组 vs 表达式数组长度不匹配 (防御性: parse_asm_operand_list 异常分支)
        if output_constraints.len() != output_names.len() || output_names.len() != output_count {
            let expected = output_count;
            if output_constraints.len() != expected {
                self.diags.push(Diagnostic::err(
                    "E0014",
                    format!(
                        "asm output constraint count ({}) != output operand count ({})",
                        output_constraints.len(),
                        expected
                    ),
                    sp.clone(),
                ));
            }
            if output_names.len() != expected {
                self.diags.push(Diagnostic::err(
                    "E0014",
                    format!(
                        "asm output name count ({}) != output operand count ({})",
                        output_names.len(),
                        expected
                    ),
                    sp.clone(),
                ));
            }
        }
        let input_count = inputs.len();
        if input_constraints.len() != input_names.len() || input_names.len() != input_count {
            if input_constraints.len() != input_count {
                self.diags.push(Diagnostic::err(
                    "E0014",
                    format!(
                        "asm input constraint count ({}) != input operand count ({})",
                        input_constraints.len(),
                        input_count
                    ),
                    sp.clone(),
                ));
            }
            if input_names.len() != input_count {
                self.diags.push(Diagnostic::err(
                    "E0014",
                    format!(
                        "asm input name count ({}) != input operand count ({})",
                        input_names.len(),
                        input_count
                    ),
                    sp.clone(),
                ));
            }
        }

        // 0. 匹配约束 (matching constraint) 数字越界检测 (W0008)
        //    输入约束中的数字 (如 "0", "1") 表示与对应编号操作数共用寄存器.
        //    mini-asm 兼容策略: 这些原本由 GCC hard error 的非法操作数
        //    不阻断编译, 交给后端 warning + nop fallback 继续发射.
        for (input_idx, constraint) in input_constraints.iter().enumerate() {
            let (_, _, _, match_digit) = Self::parse_asm_constraint_flags(constraint);
            if let Some(n) = match_digit {
                let n_usize = n as usize;
                if n_usize >= output_count {
                    self.diags.push(Diagnostic::warn(
                        "W0008",
                        format!(
                            "matching constraint references invalid operand number '{}' for input operand {}",
                            n, input_idx
                        ),
                        sp.clone(),
                    ).with_hint(
                        if output_count == 0 {
                            "no output operands defined; matching constraints normally require outputs".into()
                        } else {
                            format!(
                                "matching constraint digits normally reference an output operand (0 to {}); use a regular constraint if you intended an independent input",
                                output_count.saturating_sub(1)
                            )
                        }
                    ));
                }
                if n_usize >= total_ops {
                    self.diags.push(Diagnostic::warn(
                        "W0008",
                        format!(
                            "matching constraint references operand {} but only {} operand(s) provided",
                            n, total_ops
                        ),
                        sp.clone(),
                    ).with_hint(
                        "add the missing operand or fix the matching constraint digit"
                    ));
                }
            }
        }
        // 输出约束中的匹配约束: 输出本身不应带匹配数字.
        for (output_idx, constraint) in output_constraints.iter().enumerate() {
            let (_, _, _, match_digit) = Self::parse_asm_constraint_flags(constraint);
            if let Some(n) = match_digit {
                self.diags.push(Diagnostic::warn(
                    "W0008",
                    format!(
                        "matching constraint digit '{}' not allowed in output operand {} constraint",
                        n, output_idx
                    ),
                    sp.clone(),
                ).with_hint(
                    "output operands already define their own number; use '+' for read-write output instead"
                ));
            }
        }

        // 1. 输出约束必须含 '=' 或 '+' 前缀 (E0014)
        for (i, c) in output_constraints.iter().enumerate() {
            let stripped = c.trim();
            if !stripped.starts_with('=') && !stripped.starts_with('+') {
                self.diags.push(
                    Diagnostic::err(
                        "E0014",
                        format!(
                            "output operand {} constraint '{}' missing '=' or '+' prefix",
                            i, c
                        ),
                        sp.clone(),
                    )
                    .with_hint("add '=' for write-only or '+' for read-write output"),
                );
            }
        }
        // 2. 重复操作数名检测 (W0008, 对齐 mini-asm warning+nop 策略)
        let mut seen_names: HashSet<&str> = HashSet::new();
        for name in output_names.iter().chain(input_names.iter()).flatten() {
            if !name.is_empty() && !seen_names.insert(name.as_str()) {
                self.diags.push(
                    Diagnostic::warn(
                        "W0008",
                        format!("duplicate asm operand name '{}'", name),
                        sp.clone(),
                    )
                    .with_hint("each named operand must have a unique name"),
                );
            }
        }
        // 3. 命名/位置操作数混用 (W0007):
        //    GNU C 明确允许混用命名和位置操作数, Linux 内核大量使用此模式
        //    (通过宏展开生成). GCC 自身不警告此行为, dcc 也不应警告.
        //    保留检测逻辑但不再发出诊断.
        // 4. 约束与表达式类型不匹配 (W0005) 在 codegen 层统一完成，
        //    以 matched constraint、多重约束和显式寄存器分类为准。
        // 5. 模板占位符数量与操作数数量不匹配 (W0008)
        let total_ops = outputs.len() + inputs.len();
        // GCC 的模板编号把每个 `+` 输出的隐式输入半排在全部显式操作数之后，
        // 所以 `+a` 单独一个操作数时 %1 合法（pr110228 的 `%q1`），而 `=` 输出
        // 没有输入半（%1 越界）。这里只影响模板越界判定，不动匹配约束那条。
        let template_ops = total_ops
            + output_constraints
                .iter()
                .filter(|c| c.trim().starts_with('+'))
                .count();
        let bytes = asm_str.as_bytes();
        let mut pos = 0;
        let mut max_idx: Option<usize> = None;
        while pos < bytes.len() {
            if bytes[pos] == b'%' {
                pos += 1;
                if pos >= bytes.len() {
                    break;
                }
                // 跳过 %% 转义
                if bytes[pos] == b'%' {
                    pos += 1;
                    continue;
                }
                // 跳过修饰符字母 (b/w/h/k/q/a/P)
                let mut had_l_modifier = false;
                while pos < bytes.len()
                    && matches!(bytes[pos], b'b' | b'w' | b'h' | b'k' | b'q' | b'a' | b'P' | b'l')
                {
                    if bytes[pos] == b'l' {
                        had_l_modifier = true;
                    }
                    pos += 1;
                    if pos >= bytes.len() {
                        break;
                    }
                }
                if pos >= bytes.len() {
                    break;
                }
                if bytes[pos] == b'[' {
                    // %l[name] 是 goto label 引用, 非操作数引用
                    if had_l_modifier {
                        // 跳过整个 %[...] 块
                        while pos < bytes.len() && bytes[pos] != b']' {
                            pos += 1;
                        }
                        if pos < bytes.len() {
                            pos += 1; // skip ']'
                        }
                    } else {
                        // 命名操作数引用 %[name]: 验证名称存在
                        pos += 1;
                        let start = pos;
                        while pos < bytes.len() && bytes[pos] != b']' {
                            pos += 1;
                        }
                        if pos < bytes.len() {
                            pos += 1; // skip ']'
                        }
                        let name = &asm_str[start..pos.saturating_sub(1)];
                        if !name.is_empty() {
                            let all_names_flat: Vec<&str> = output_names
                                .iter()
                                .chain(input_names.iter())
                                .filter_map(|n| n.as_deref())
                                .collect();
                            if !all_names_flat.contains(&name) {
                                self.diags.push(
                                    Diagnostic::warn(
                                        "W0008",
                                        format!(
                                            "asm template references unnamed operand \
                                         '%[{}]' which does not exist; emitted as nop",
                                            name
                                        ),
                                        sp.clone(),
                                    )
                                    .with_hint("check the operand name or add it to the list"),
                                );
                            }
                        }
                    }
                } else if bytes[pos].is_ascii_digit() {
                    let start = pos;
                    while pos < bytes.len() && bytes[pos].is_ascii_digit() {
                        pos += 1;
                    }
                    // %lN 是 goto label 引用, 不计入普通操作数索引
                    if !had_l_modifier {
                        if let Ok(idx) = asm_str[start..pos].parse::<usize>() {
                            max_idx = Some(max_idx.map_or(idx, |m: usize| m.max(idx)));
                        }
                    }
                } else {
                    pos += 1;
                }
            } else {
                pos += 1;
            }
        }
        if let Some(max) = max_idx {
            if max >= template_ops && template_ops > 0 {
                self.diags.push(
                    Diagnostic::warn(
                        "W0008",
                        format!(
                            "asm template references operand %{} but only {} \
                         operand(s) provided; emitted as nop",
                            max, template_ops
                        ),
                        sp.clone(),
                    )
                    .with_hint("add the missing operand or fix the template index"),
                );
            }
        }
    }

    /// 把体内「块作用域的 extern 声明」复制一份到文件作用域，按名字去重。
    ///
    /// 为什么要上提（C11 6.2.2p4 + 6.7p2-3：`{ extern int x; … }` 指明外层全局对象，
    /// 链接是 external，本块不创建对象）：这条声明留在体内时，SSA 侧已经按「不是局部」
    /// 处理它（`ssa::build::lower_block` / `ssa::lower::collect_local_decls` 都跳过 extern），
    /// 重建函数体时就把这条声明丢了；codegen 随后再看时既不知道全局表里有这个名字，
    /// 只能在「体内被引用的未知名字」兜底臂上把它当成局部分一个栈槽 ——
    /// `{ extern int gt; p = &gt; }` 于是交出栈地址。SQLite 测试套的 `Sqlitetest2_Init`
    /// 正好用这种声明把六个 io-error 变量 `Tcl_LinkVar` 给 Tcl，链错后 io-error 故障注入
    /// 整体失效（单跑 altermalloc2 的 ioerr 循环只剩 1 个用例，gcc 是 20；在 quick.test
    /// 里同一个循环反而失控到 100 万+ 用例）。
    ///
    /// 上提到文件作用域后，codegen 的全局采集本来就会把 `extern` 纯声明登成
    /// SHN_UNDEF 条目，于是“这个名字属于全局”在**任何一档、任何一条入口**上都成立；
    /// 体内那条声明继续留着（名称解析与调试信息需要它），它不占存储也不占帧内槽。
    fn hoist_block_extern(&mut self, d: &Decl) {
        let Decl::Var(v) = d else { return };
        if !(v.is_extern && v.init.is_none() && self.in_function) {
            return;
        }
        if self.hoisted_extern_names.contains(&v.name.name) {
            return;
        }
        self.hoisted_extern_names.insert(v.name.name.clone());
        self.hoisted_externs.push(Decl::Var(v.clone()));
    }

    pub fn program(&mut self) -> (Program, Vec<Diagnostic>) {
        let mut decls = vec![];
        while self.cur.kind != TokKind::Eof {
            if self.cur.kind == TokKind::Semi {
                self.advance();
                continue;
            }
            match self.parse_decl() {
                Some(d) => {
                    decls.extend(d);
                },
                None => {
                    if !self.finished {
                        self.advance();
                    } else {
                        break;
                    }
                },
            }
        }
        // 体内块作用域 extern 声明的上提结果补到文件作用域（先于任何后续 pass）
        decls.extend(std::mem::take(&mut self.hoisted_externs));
        // C23 [[fallthrough]] 诊断: 在 switch case 末尾缺失标注时给出提示.
        self.check_implicit_fallthrough(&decls);
        (
            Program {
                decls,
                fenv_access: self.opts.fenv_access,
                fp_contract: self.opts.fp_contract,
                cx_limited_range: self.opts.cx_limited_range,
            },
            std::mem::take(&mut self.diags),
        )
    }

    /// 从 case body 末尾向前查找最后一条"有效语句"（跳过空语句、标签）.
    /// 返回找到的语句的引用，空 body 返回 None.
    fn last_effective_stmt(body: &Block) -> Option<&Stmt> {
        for item in body.items.iter().rev() {
            match item {
                BlockItem::Stmt(s) => match s {
                    // 空语句跳过
                    Stmt::Expr { e, .. } if Self::is_null_stmt_expr(e) => continue,
                    // 标签：递归看被标记的语句
                    Stmt::Label { stmt, .. } => return Self::last_effective_stmt_of_labeled(stmt),
                    // Block：递归进入找最后一条
                    Stmt::Block { b, .. } => {
                        if let Some(s) = Self::last_effective_stmt(b) {
                            return Some(s);
                        }
                        continue;
                    },
                    _ => return Some(s),
                },
                BlockItem::Decl(_) => continue,
            }
        }
        None
    }

    fn last_effective_stmt_of_labeled(s: &Stmt) -> Option<&Stmt> {
        match s {
            Stmt::Label { stmt, .. } => Self::last_effective_stmt_of_labeled(stmt),
            Stmt::Block { b, .. } => Self::last_effective_stmt(b),
            Stmt::Expr { e, .. } if Self::is_null_stmt_expr(e) => None,
            _ => Some(s),
        }
    }

    /// 判断表达式是否是空语句占位 (Expr::Int { v: 0 })
    fn is_null_stmt_expr(e: &Expr) -> bool {
        matches!(e, Expr::Int { v: 0, .. })
    }

    /// 登记变量限定符，连同登记时的作用域深度；同名多条时由 [`Self::var_qual_of`]
    /// 取「深度不超过当前作用域」的最后一条。
    fn register_var_qual(&mut self, name: &str, q: QualifierFlags) {
        let d = self.locals.depth();
        if !self.in_function {
            // 文件作用域：另存一份永不清除的副本（见 `global_var_quals` 注释）。
            // 函数体内的 static 局部不在此列 —— 它们的可见性受块作用域约束，
            // 由 `var_quals` 的深度判据处理。
            self.global_var_quals.insert(name.to_string(), q);
        }
        self.var_quals
            .entry(name.to_string())
            .or_default()
            .push((d, q));
    }

    /// 查当前作用域里**看得到**的那一份限定符（出块的块级声明自然失效）。
    fn var_qual_of(&self, name: &str) -> Option<QualifierFlags> {
        let d = self.locals.depth();
        self.var_quals
            .get(name)
            .and_then(|list| list.iter().rev().find(|(rd, _)| *rd <= d).map(|(_, q)| *q))
    }

    /// 登记「const 局部 + 常量初值」的名字→值（与 [`Self::register_var_qual`] 同口径）。
    ///
    /// 只被解析期的静态断言消费：`_Static_assert` 要 ICE，而 C 标准不把 const
    /// 局部算进去；GCC 到 `-O2` 才折（`-O0` 报「expression in static assertion is
    /// not constant」）。内核 `drivers/nvme/common/auth.c` 的 `label_len` 就是这个形状。
    /// 初值先按当前可见的 const 局部表求值，因此 `const int b = a + 1;` 这种链条
    /// 也能折；折不动就不登记（宁可报「非常量」，不要登记一个错值）。
    fn register_const_value(&mut self, name: &str, quals: QualifierFlags, init: &Expr) {
        if !self.in_function || name.is_empty() || !quals.contains(QualifierFlags::CONST) {
            return;
        }
        let visible = self.visible_const_locals();
        let Ok(v) = const_eval::eval_with_locals(init, &visible, self.opts.fenv_access) else {
            return;
        };
        let d = self.locals.depth();
        self.const_locals
            .entry(name.to_string())
            .or_default()
            .push((d, v));
    }

    /// 当前作用域**看得到**的 const 局部值（同名取最内层）。
    fn visible_const_locals(&self) -> HashMap<String, i128> {
        let d = self.locals.depth();
        let mut m = HashMap::new();
        for (name, list) in &self.const_locals {
            if let Some((_, v)) = list.iter().rev().find(|(rd, _)| *rd <= d) {
                m.insert(name.clone(), *v);
            }
        }
        m
    }

    /// 是否为「按定义不返回」的内建调用（`__builtin_unreachable()` / `__builtin_trap()`）。
    /// 只抽成小函数是为了上面那条注释能贴在 `stmt_terminates` 里读得通，
    /// 而不是把五层嵌套的 `matches!` 塞进匹配臂。
    fn is_noreturn_builtin_call(e: &Expr) -> bool {
        if let Expr::Call { callee, .. } = e {
            if let Expr::Ident { name, .. } = &**callee {
                return name.name == "__builtin_unreachable" || name.name == "__builtin_trap";
            }
        }
        false
    }

    /// 判断 switch case 体最后一条语句是否会终止控制流 (break/return/continue/goto).
    /// 用于 GCC `-Wimplicit-fallthrough` 等价诊断.
    fn stmt_terminates(s: &Stmt) -> bool {
        match s {
            Stmt::Break { .. }
            | Stmt::Return { .. }
            | Stmt::Continue { .. }
            | Stmt::Goto { .. }
            | Stmt::GotoIndirect { .. } => true,
            Stmt::Fallthrough { .. } => true, // fallthrough 视为一种终止（有意贯穿）
            // `__builtin_unreachable()` / `__builtin_trap()` 按定义不返回：内核的
            // `BUG()` 在 x86 上展开成 `emit_trap_instr(); __builtin_unreachable();`
            // （`arch/x86/include/asm/bug.h`），末尾就是这一条。不认它就把
            // `arch/x86/kernel/kprobes/core.c:948` 那种以 `BUG();` 收尾的 case 判成
            // 隐式贯穿（gcc 不报）。
            // if/while 等复合语句, 全部路径终止才视为终止.
            Stmt::If { then_, else_, .. } => {
                Self::stmt_terminates(then_)
                    && else_.as_ref().is_some_and(|e| Self::stmt_terminates(e))
            },
            Stmt::Block { b, .. } => {
                Self::last_effective_stmt(b).is_some_and(Self::stmt_terminates)
            },
            Stmt::Label { stmt, .. } => Self::stmt_terminates(stmt),
            Stmt::Switch { .. } => true, // switch 内的 break 已在内部处理
            Stmt::While { .. } | Stmt::For { .. } | Stmt::AsmGoto { .. } => false,
            // `do { … } while (0)` 是内核宏的标准包装形状（`BUG()` 就是它，体内末尾
            // 是 `__builtin_unreachable();`）。条件恒假 ⇒ 循环体恰好执行一次且不回头，
            // 终止性等价于体内最后一条语句；不认它就报 `arch/x86/kernel/kprobes/core.c:948`
            // 这种以 `BUG();` 收尾的 case（gcc 不报）。而 `while (0)`/`for (;;)` 不进这一臂：
            // 条件恒假的 while 是零次执行，控制流照常往下走，不是终止。
            Stmt::Do { body, cond, .. } => {
                matches!(crate::const_eval::eval(cond), Ok(0)) && Self::stmt_terminates(body)
            },
            Stmt::Expr { e, .. } => Self::is_noreturn_builtin_call(e),
            // C++ 零成本 EH: 受保护调用正常返回后落到下一条语句, 落地垫序言
            // 本身也不是终止语句, 两者都不影响 fallthrough 判定.
            Stmt::Invoke { .. } | Stmt::EhLandingPad { .. } => false,
        }
    }

    /// 从 case body 中查找第一个 Fallthrough 语句的 span（用于 misplaced 警告定位）.
    fn find_fallthrough_span(body: &Block) -> Option<Span> {
        for item in &body.items {
            match item {
                BlockItem::Stmt(Stmt::Fallthrough { span }) => return Some(span.clone()),
                BlockItem::Stmt(Stmt::Block { b, .. }) => {
                    if let Some(s) = Self::find_fallthrough_span(b) {
                        return Some(s);
                    }
                },
                _ => {},
            }
        }
        None
    }

    /// 递归扫描 Program 中所有 switch 案例, 检查未标注的隐式贯穿.
    /// 诊断级别与 GCC `-Wimplicit-fallthrough` 一致.
    fn check_implicit_fallthrough(&mut self, decls: &[Decl]) {
        if !self.opts.warn_implicit_fallthrough {
            return;
        }
        for d in decls {
            self.check_fallthrough_decl(d);
        }
    }

    fn check_fallthrough_decl(&mut self, d: &Decl) {
        match d {
            Decl::Func(f) => {
                if let Some(body) = &f.body {
                    for item in &body.items {
                        if let BlockItem::Stmt(s) = item {
                            self.check_fallthrough_stmt(s);
                        }
                    }
                }
            },
            Decl::Var(_)
            | Decl::StructDef(_)
            | Decl::UnionDef(_)
            | Decl::EnumDef(_)
            | Decl::Typedef { .. }
            | Decl::GlobalAsm { .. } => {},
        }
    }

    fn check_fallthrough_stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Switch { cases, .. } => {
                let n = cases.len();
                for (i, c) in cases.iter().enumerate() {
                    // 最后一个 case 之后即退出 switch, 不存在贯穿.
                    if i + 1 == n {
                        continue;
                    }
                    // 空 case 体是合法的 (允许 fallthrough 而无需标注).
                    if c.body.items.is_empty() {
                        continue;
                    }
                    // 找到 case 体最后一条有效语句（跳过空语句、标签、声明）.
                    let last = Self::last_effective_stmt(&c.body);
                    match last {
                        // 最后一条有效语句是 fallthrough：合法标注
                        Some(Stmt::Fallthrough { .. }) => {},
                        // 最后一条有效语句终止控制流：不会贯穿
                        Some(s) if Self::stmt_terminates(s) => {},
                        // 根本没有有效语句，而且连声明也没有：这一支只是又一组 `case` 标签
                        // （`case A: case B:` 那种共享体的写法），没有语句被跨过。gcc 实测
                        // 对这种写法不报（ft3.c 的 `e_case`），而 `case 1: int y = 2;` 这种
                        // **只有一句声明**的仍要报（同实测的 `decl_bare`），所以不能一律跳过。
                        // `items.is_empty()` 盖不住前者：展开后本支体里还剩一条空语句占位，
                        // `last_effective_stmt` 只能返回 None（实测 `arch/x86/kernel/cpu/bugs.c:2945`）。
                        None if !c
                            .body
                            .items
                            .iter()
                            .any(|it| matches!(it, BlockItem::Decl(_))) => {},
                        // 其他情况：未标注的隐式贯穿
                        _ => {
                            // 如果 body 中有 fallthrough 但不在最后，额外发 misplaced 警告
                            if let Some(mis_span) = Self::find_fallthrough_span(&c.body) {
                                self.diags.push(Diagnostic::warn(
                                    "W0502",
                                    "fallthrough attribute is not at the end of a case label",
                                    mis_span,
                                ).with_hint("move `[[fallthrough]];` to the last statement before the next case label"));
                            }
                            self.diags.push(Diagnostic::warn(
                                "W0501",
                                "implicit fallthrough between switch cases (use [[fallthrough]] to mark intentional fallthrough)",
                                c.span.clone(),
                            ).with_hint("add `[[fallthrough]];` at the end of the case body to silence this warning"));
                        },
                    }
                }
                // 递归检查 case 体内部嵌套的 switch / break / ...
                for c in cases {
                    for item in &c.body.items {
                        if let BlockItem::Stmt(s) = item {
                            self.check_fallthrough_stmt(s);
                        }
                    }
                }
            },
            Stmt::Block { b, .. } => {
                for item in &b.items {
                    if let BlockItem::Stmt(s) = item {
                        self.check_fallthrough_stmt(s);
                    }
                }
            },
            Stmt::If { then_, else_, .. } => {
                self.check_fallthrough_stmt(then_);
                if let Some(e) = else_ {
                    self.check_fallthrough_stmt(e);
                }
            },
            Stmt::While { body, .. } | Stmt::For { body, .. } | Stmt::Do { body, .. } => {
                self.check_fallthrough_stmt(body);
            },
            Stmt::Label { stmt, .. } => {
                self.check_fallthrough_stmt(stmt);
            },
            _ => {},
        }
    }

    fn parse_decl(&mut self) -> Option<Vec<Decl>> {
        // __GIMPLE: GCC 内部 IR 语法，跳过整个函数声明
        // 检测: 如果当前声明包含 __GIMPLE, 跳过到函数体结束
        if self.cur.kind == TokKind::Ident && self.cur.text == "__GIMPLE" {
            // 向前扫描找到函数体 { ... } 并跳过
            while self.cur.kind != TokKind::LBrace
                && self.cur.kind != TokKind::Semi
                && self.cur.kind != TokKind::Eof
            {
                self.advance();
            }
            if self.cur.kind == TokKind::LBrace {
                self.advance();
                let mut depth = 1i32;
                while depth > 0 && self.cur.kind != TokKind::Eof {
                    if self.cur.kind == TokKind::LBrace {
                        depth += 1;
                    } else if self.cur.kind == TokKind::RBrace {
                        depth -= 1;
                    }
                    if depth > 0 {
                        self.advance();
                    }
                }
                if self.cur.kind == TokKind::RBrace {
                    self.advance();
                }
            } else if self.cur.kind == TokKind::Semi {
                self.advance();
            }
            return Some(vec![]);
        }
        // __extension__: GNU 扩展前缀，直接跳过
        if self.cur.kind == TokKind::Ident && self.cur.text == "__extension__" {
            self.advance();
        }
        // C23 [[attributes]]: 静默跳过
        self.parse_std_attributes();
        // constexpr: C23 编译期常量声明.
        // 变量: 隐含 const + static, 必须常量初始化; 函数: 等价 inline + always_inline.
        while self.cur.kind == TokKind::Ident && self.cur.text == "constexpr" {
            self.decl_attrs.is_always_inline = true;
            self.decl_attrs.is_constexpr = true;
            self.spec_quals |= QualifierFlags::CONST;
            self.advance();
            self.parse_std_attributes();
        }
        // _Static_assert(expr, msg): C11 编译期断言; C23 static_assert 同义
        if self.cur.kind == TokKind::Ident
            && (self.cur.text == "_Static_assert" || self.cur.text == "static_assert")
        {
            return self.parse_static_assert().map(|_| vec![]);
        }
        // 预处理未完全展开的静态分支 key 声明 → 语义补全为 extern struct static_key_{false,true}
        if self.cur.kind == TokKind::Ident && self.cur.text.starts_with("_DECLARE_STATIC_KEY_") {
            return self.parse_static_key_decl();
        }
        // 解析声明开头的 __attribute__: GCC 扩展, 如 __attribute__((section(".init.text"))) int foo()
        let leading_attrs = self.parse_attributes();
        self.decl_storage = StorageClass::default();
        // 保留 C23 标志: 上面已解析, 重置 decl_attrs 后需恢复
        let was_constexpr = self.decl_attrs.is_constexpr;
        let was_nodiscard = self.decl_attrs.is_nodiscard;
        self.decl_attrs = ParsedAttrs::default();
        self.decl_attrs.is_constexpr = was_constexpr;
        self.decl_attrs.is_nodiscard = was_nodiscard;
        // 文件级 asm: 必须在 skip_asm_label 之前, 因为 __asm__("...") 与 asm 标签共享相同 token 模式
        if self.cur.kind == TokKind::Ident && (self.cur.text == "__asm__" || self.cur.text == "asm")
        {
            let sp = self.cur.span.clone();
            self.advance();
            // 可选的 volatile/const/inline
            let global_asm_volatile = self.skip_asm_qualifiers();
            // 解析带约束的内联汇编表达式
            if self.cur.kind == TokKind::LParen {
                if let Some(Expr::AsmExpr {
                    asm_str,
                    outputs,
                    output_names,
                    output_constraints,
                    inputs,
                    input_names,
                    input_constraints,
                    clobbers,
                    span,
                    ..
                }) = self.parse_asm_expr(sp.clone(), global_asm_volatile)
                {
                    if !self.expect(TokKind::Semi, "';'") {
                        return None;
                    }
                    return Some(vec![Decl::GlobalAsm {
                        asm_str,
                        outputs,
                        output_names,
                        output_constraints,
                        inputs,
                        input_names,
                        input_constraints,
                        clobbers,
                        span,
                    }]);
                }
                return None;
            } else {
                self.err_here(
                    "E0001",
                    "expected '(' after asm",
                    Some("asm requires parentheses: asm(\"instructions\" : ...)"),
                );
                return None;
            }
        }
        // 跳过声明开头的 __asm__("label") (在文件级 asm 之后, 避免误吞)
        self.skip_asm_label();
        // typedef
        if self.cur.kind == TokKind::KwTypedef {
            self.advance();
            let mut ty = self.parse_type_mode(true)?;
            // mode 和 vector_size 均已由 parse_type_mode → finish_type 处理:
            // mode 先改变基类型大小, 然后 vector_size 将基类型包装为 Vector.
            // typedef 路径无需额外处理这两个属性.
            ty = self.parse_ptr_suffix(ty);
            // typedef ret_type ((*name)(params)) —— 声明符整体多包一层括号
            // (C11 6.7.6)。与 struct 成员处的 DR_STE_CTX_BUILDER 同形；
            // 此前 `((` 两个既有分支均不命中, 名字解析在 `(` 上报 E0004。
            if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::LParen {
                let sv = self.save_parse_state();
                self.advance(); // 外层 (
                self.advance(); // 内层 (
                if self.cur.kind == TokKind::Star {
                    self.advance(); // *
                    self.skip_ptr_qualifiers();
                    let name = self.parse_typedef_name()?;
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    // 内层参数列表: (*name)(params) 中的 (params)
                    if self.cur.kind == TokKind::LParen {
                        self.advance();
                        let params = self.parse_params()?;
                        if !self.expect(TokKind::RParen, "')'") {
                            return None;
                        }
                        // 关闭外层 )
                        if !self.expect(TokKind::RParen, "')'") {
                            return None;
                        }
                        let func_ty = Type::Func(
                            Box::new(ty.into()),
                            params.iter().map(|p| p.ty.clone().into()).collect(),
                        );
                        let ptr_ty = Type::Ptr(Box::new(func_ty.into()));
                        let sp = name.span.clone();
                        self.skip_post_decl_modifiers();
                        if !self.expect(TokKind::Semi, "';'") {
                            return None;
                        }
                        if !self.register_typedef(&name, ptr_ty.clone()) {
                            return None;
                        }
                        return Some(vec![Decl::Typedef {
                            name,
                            ty: ptr_ty,
                            span: sp,
                        }]);
                    }
                }
                // 其他 `((` 形状 (如 `typedef T ((name))`): 回滚交回原路径
                self.restore_parse_state(&sv);
            }
            // typedef ret_type (name)(params) — 无 * 的函数 typedef
            // `(` 后是 `__attribute__` / `__seg_*` 时不是名字，是函数指针声明符里
            // 写在 `*` 前的属性，必须交给下面的 (`(*name)`) 分支
            // （efistub.h:216 的 `typedef void (__efiapi *efi_event_notify_t)(...)`）。
            if self.cur.kind == TokKind::LParen
                && self.peek.kind == TokKind::Ident
                && !self.paren_decl_attr_ahead()
            {
                self.advance(); // (
                let name = self.parse_typedef_name()?;
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                if self.cur.kind == TokKind::LParen {
                    self.advance();
                    let params = self.parse_params()?;
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    let func_ty = Type::Func(
                        Box::new(ty.into()),
                        params.iter().map(|p| p.ty.clone().into()).collect(),
                    );
                    let sp = name.span.clone();
                    // 函数指针 typedef 后的属性: typedef void (*fp)(void) __attribute__((noreturn));
                    self.skip_post_decl_modifiers();
                    if !self.expect(TokKind::Semi, "';'") {
                        return None;
                    }
                    if !self.register_typedef(&name, func_ty.clone()) {
                        return None;
                    }
                    return Some(vec![Decl::Typedef {
                        name,
                        ty: func_ty,
                        span: sp,
                    }]);
                }
            }
            // 函数指针 typedef: typedef ret_type (*name)(params)
            // 嵌套函数指针 typedef: typedef ret_type (*(*name)(params1))(params2)
            // 属性/段限定符写在 `*` 前: typedef ret_type (__attribute__((ms_abi)) *name)(params);
            // `__efiapi` 正是这样展开的（efistub.h:216/751）—— 只看 `(` 后是不是 `*`
            // 会把 `__attribute__` 当成 typedef 名字，随后 expect(')') 报 E0001。
            // 吃掉外层的 ( 与 * (此时 cur 从 ( / * 变为 name 或 内层 ( / * )
            let mut attr_before_star = false;
            if self.paren_decl_attr_ahead() {
                let sv = self.save_parse_state();
                self.advance(); // 外层 (
                self.skip_attributes();
                self.skip_ptr_qualifiers();
                if self.cur.kind == TokKind::Star {
                    attr_before_star = true;
                } else {
                    self.restore_parse_state(&sv);
                }
            }
            if attr_before_star
                || (self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Star)
            {
                if !attr_before_star {
                    self.advance(); // 外层 (
                }
                self.advance(); // 外层 *
                                // 跳过 const/volatile/restrict
                while matches!(
                    self.cur.kind,
                    TokKind::KwConst | TokKind::KwVolatile | TokKind::KwRestrict
                ) {
                    self.advance();
                }
                // 嵌套: cur 是内层 ( 且 peek 是内层 *
                if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Star {
                    self.advance(); // 内层 (
                    self.advance(); // 内层 *
                    let inner_name = self.parse_typedef_name()?;
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    // 内层参数列表: 形如 (int)
                    let inner_params = if self.cur.kind == TokKind::LParen {
                        self.advance();
                        let ps = self.parse_params()?;
                        if !self.expect(TokKind::RParen, "')'") {
                            return None;
                        }
                        ps
                    } else {
                        vec![]
                    };
                    // 内层函数返回类型是 ty (ret_type). 内层函数类型: Func(ty, inner_params).
                    let inner_func_ty = Type::Func(
                        Box::new(ty.clone().into()),
                        inner_params.iter().map(|p| p.ty.clone().into()).collect(),
                    );
                    // 关闭外层 (* 的 )
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    // 外层参数列表: 形如 (void)
                    let outer_params = if self.cur.kind == TokKind::LParen {
                        self.advance();
                        let ps = self.parse_params()?;
                        if !self.expect(TokKind::RParen, "')'") {
                            return None;
                        }
                        ps
                    } else {
                        vec![]
                    };
                    // 外层函数返回类型是内层函数指针 (Ptr(inner_func_ty)).
                    let inner_ptr_ty = Type::Ptr(Box::new(inner_func_ty.into()));
                    let outer_func_ty = Type::Func(
                        Box::new(inner_ptr_ty.into()),
                        outer_params.iter().map(|p| p.ty.clone().into()).collect(),
                    );
                    let final_ty = Type::Ptr(Box::new(outer_func_ty.into()));
                    let sp = inner_name.span.clone();
                    self.skip_post_decl_modifiers();
                    if !self.expect(TokKind::Semi, "';'") {
                        return None;
                    }
                    if !self.register_typedef(&inner_name, final_ty.clone()) {
                        return None;
                    }
                    return Some(vec![Decl::Typedef {
                        name: inner_name,
                        ty: final_ty,
                        span: sp,
                    }]);
                }
                // 简单函数指针: typedef ret_type (*name)(params)
                let name = self.parse_typedef_name()?;
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                if self.cur.kind == TokKind::LParen {
                    self.advance();
                    let params = self.parse_params()?;
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    let func_ty = Type::Func(
                        Box::new(ty.into()),
                        params.iter().map(|p| p.ty.clone().into()).collect(),
                    );
                    let ptr_ty = Type::Ptr(Box::new(func_ty.into()));
                    let sp = name.span.clone();
                    // 函数指针 typedef 后的属性: typedef void (*entry_func)(void) __attribute__((noreturn));
                    self.skip_post_decl_modifiers();
                    if !self.expect(TokKind::Semi, "';'") {
                        return None;
                    }
                    if !self.register_typedef(&name, ptr_ty.clone()) {
                        return None;
                    }
                    return Some(vec![Decl::Typedef {
                        name,
                        ty: ptr_ty,
                        span: sp,
                    }]);
                } else if self.cur.kind == TokKind::LBracket {
                    // typedef int (*arrp)[3]; —— 「指向数组的指针」的 typedef。
                    // 这条分支此前只认函数指针（`)` 后必须是 `(`），所以
                    // `typedef int (*arrp)[3];` 在 gcc 能过的写法上连报 E0004/E0001/E0003
                    // 三条错。与形参路径 `int (*pa)[3]` 是同一个声明符形状，那边
                    // 刚因为「先包指针再加数组后缀」的结合顺序错过一次，这里直接把
                    // 顺序写对：数组后缀**先**作用于基类型，再包一层指针。
                    let arr_ty = self.parse_array_suffix(ty);
                    let ptr_ty = Type::Ptr(Box::new(arr_ty.into()));
                    let sp = name.span.clone();
                    self.skip_post_decl_modifiers();
                    if !self.expect(TokKind::Semi, "';'") {
                        return None;
                    }
                    if !self.register_typedef(&name, ptr_ty.clone()) {
                        return None;
                    }
                    return Some(vec![Decl::Typedef {
                        name,
                        ty: ptr_ty,
                        span: sp,
                    }]);
                }
            }
            // GCC 扩展: 允许无名的 typedef 声明 (如 `typedef union { ... };`)
            // 这种情况下没有实际的 typedef 名称, 直接跳过
            let name = match self.cur.kind {
                TokKind::Ident | TokKind::KwBool => {
                    let id = Ident {
                        name: self.cur.text.clone(),
                        span: self.cur.span.clone(),
                    };
                    self.advance();
                    Some(id)
                },
                TokKind::Semi => None, // GCC 扩展: 无名 typedef
                _ => {
                    self.err_here(
                        "E0004",
                        format!("expected identifier, got {:?}", self.cur.kind),
                        Some("identifiers must start with a letter or '_'"),
                    );
                    None
                },
            };
            let name = match name {
                Some(n) => n,
                None => {
                    // 无名 typedef: 跳过, 期望分号
                    if !self.expect(TokKind::Semi, "';'") {
                        return None;
                    }
                    return Some(vec![]);
                },
            };
            let sp = name.span.clone();
            // 函数 typedef: typedef ret_type name(params)
            if self.cur.kind == TokKind::LParen {
                self.advance();
                let params = self.parse_params()?;
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                let func_ty = Type::Func(
                    Box::new(ty.clone().into()),
                    params.iter().map(|p| p.ty.clone().into()).collect(),
                );
                // 函数 typedef 后的属性
                self.skip_post_decl_modifiers();
                if !self.expect(TokKind::Semi, "';'") {
                    return None;
                }
                if !self.register_typedef(&name, func_ty.clone()) {
                    return None;
                }
                return Some(vec![Decl::Typedef {
                    name,
                    ty: func_ty,
                    span: sp,
                }]);
            }
            // 数组 typedef: typedef T name[N] / name[]
            // 多维数组按 C11 6.7.6.2p4 从内向外结合: `T name[2][8]` 是
            // "2 个 T[8]" (最内层元素先与 [8] 结合). 收集全部维度后反转
            // 再逐层包裹, 与函数指针数组的 array_sizes.rev() 实现一致.
            let mut arr_sizes = Vec::new();
            while self.cur.kind == TokKind::LBracket {
                self.advance();
                let arr_size = if self.cur.kind != TokKind::RBracket {
                    // 跳过 const/static/restrict 限定符
                    while matches!(
                        self.cur.kind,
                        TokKind::KwConst
                            | TokKind::KwVolatile
                            | TokKind::KwRestrict
                            | TokKind::KwStatic
                    ) {
                        self.advance();
                    }
                    if self.cur.kind == TokKind::RBracket {
                        ArraySize::Const(0)
                    } else {
                        let e = self.parse_expr()?;
                        if let Ok(v) = crate::const_eval::eval(&e) {
                            ArraySize::Const(v.max(0) as usize)
                        } else {
                            match &e {
                                Expr::Int { v, .. } => ArraySize::Const(*v as usize),
                                _ => ArraySize::Var(Box::new(e)),
                            }
                        }
                    }
                } else {
                    ArraySize::Const(0)
                };
                if !self.expect(TokKind::RBracket, "']'") {
                    return None;
                }
                arr_sizes.push(arr_size);
            }
            for sz in arr_sizes.into_iter().rev() {
                ty = Type::Array(Box::new(ty.into()), sz);
            }
            // typedef 名称后的属性: 解析 __attribute__((vector_size(N), aligned(N), ...))
            // 使用 parse_attributes 而非 try_parse_vector_attr, 因为属性列表中
            // 可能有多个属性 (如 vector_size + may_alias), try_parse_vector_attr
            // 只处理 vector_size 并在遇到逗号等其他属性时无法正确消耗所有 token.
            if self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
                let attrs = self.parse_attributes();
                // 应用 vector_size: 将基类型包装为 Vector
                if let Some(vsize) = attrs.vector_size {
                    let elem_size = ty.size().max(1);
                    let count = vsize / elem_size;
                    ty = Type::Vector(Box::new(ty.into()), count);
                }
                // 应用 mode 属性: 改变基类型的大小
                if let Some(ref mode) = attrs.mode_name {
                    let is_unsigned = matches!(
                        ty,
                        Type::UInt | Type::ULong | Type::ULongLong | Type::UChar | Type::UShort
                    );
                    if let Some(mode_ty) = self.mode_to_type(mode, is_unsigned) {
                        ty = mode_ty;
                    }
                }
                if attrs.may_alias {
                    ty = ty.mark_may_alias();
                }
            }
            let base_ty = ty.clone();
            if !self.register_typedef(&name, ty.clone()) {
                return None;
            }
            let mut all_decls = vec![Decl::Typedef { name, ty, span: sp }];
            // 支持多声明符 typedef: typedef int foo, *bar, baz();
            while self.cur.kind == TokKind::Comma {
                self.advance();
                // 解析额外指针后缀
                let mut decl_ty = base_ty.clone();
                decl_ty = self.parse_ptr_suffix(decl_ty);
                // 解析数组后缀
                while self.cur.kind == TokKind::LBracket {
                    self.advance();
                    let arr_size = if self.cur.kind != TokKind::RBracket {
                        while matches!(
                            self.cur.kind,
                            TokKind::KwConst
                                | TokKind::KwVolatile
                                | TokKind::KwRestrict
                                | TokKind::KwStatic
                        ) {
                            self.advance();
                        }
                        if self.cur.kind == TokKind::RBracket {
                            ArraySize::Const(0)
                        } else {
                            let e = self.parse_expr()?;
                            if let Ok(v) = crate::const_eval::eval(&e) {
                                ArraySize::Const(v.max(0) as usize)
                            } else {
                                match &e {
                                    Expr::Int { v, .. } => ArraySize::Const(*v as usize),
                                    _ => ArraySize::Var(Box::new(e)),
                                }
                            }
                        }
                    } else {
                        ArraySize::Const(0)
                    };
                    if !self.expect(TokKind::RBracket, "']'") {
                        return None;
                    }
                    decl_ty = Type::Array(Box::new(decl_ty.into()), arr_size);
                }
                let next_name = self.parse_typedef_name()?;
                let next_sp = next_name.span.clone();
                if !self.register_typedef(&next_name, decl_ty.clone()) {
                    return None;
                }
                all_decls.push(Decl::Typedef {
                    name: next_name,
                    ty: decl_ty,
                    span: next_sp,
                });
            }
            if !self.expect(TokKind::Semi, "';'") {
                return None;
            }
            return Some(all_decls);
        }
        // struct/union/enum 定义或声明
        if matches!(self.cur.kind, TokKind::KwStruct | TokKind::KwUnion | TokKind::KwEnum) {
            // 只用声明说明符（不含 *）：每个声明符各自 parse_ptr_suffix
            // 否则 `struct T *a, *b` 会把第一个 * 吃进 ty，导致 b 变成 T**
            self.decl_attrs.merge(leading_attrs.clone());
            let ty = self.parse_decl_specifiers()?;
            let mut storage = self.decl_storage;
            // struct/union/enum 定义后的存储类说明符:
            // `struct S { ... } extern __thread a;`
            // 存储类在结构体定义之后、变量名之前
            if !storage.is_extern && !storage.is_thread_local {
                loop {
                    if self.cur.kind == TokKind::KwExtern {
                        self.advance();
                        storage.is_extern = true;
                    } else if self.cur.kind == TokKind::KwStatic {
                        self.advance();
                        storage.is_static = true;
                    } else if self.cur.kind == TokKind::KwRegister {
                        self.advance();
                        storage.is_register = true;
                    } else if self.cur.kind == TokKind::Ident && self.cur.text == "__thread" {
                        self.advance();
                        storage.is_thread_local = true;
                    } else if self.cur.kind == TokKind::KwInline
                        || (self.cur.kind == TokKind::Ident && self.cur.text == "_Thread_local")
                    {
                        self.advance();
                    } else {
                        break;
                    }
                }
                self.decl_storage = storage;
            }
            let attrs = Self::merge_attrs(leading_attrs, std::mem::take(&mut self.decl_attrs));
            if self.cur.kind == TokKind::Semi {
                // 单独的 struct/union/enum 定义: 发射类型定义声明以便 IR 层保留类型信息 (5.1 修复)
                let span = self.cur.span.clone();
                let type_decl = match &ty {
                    Type::Struct(name, fields, _, _, may_alias) => {
                        let tag_name = name.strip_prefix("struct ").unwrap_or(name);
                        Some(Decl::StructDef(crate::ast::StructDef {
                            name: Ident {
                                name: tag_name.to_string(),
                                span: span.clone(),
                            },
                            fields: (**fields).clone(),
                            is_union: false,
                            may_alias: *may_alias,
                            span,
                        }))
                    },
                    Type::Union(name, fields, _, false, may_alias) => {
                        let tag_name = name.strip_prefix("union ").unwrap_or(name);
                        Some(Decl::UnionDef(crate::ast::StructDef {
                            name: Ident {
                                name: tag_name.to_string(),
                                span: span.clone(),
                            },
                            fields: (**fields).clone(),
                            is_union: true,
                            may_alias: *may_alias,
                            span,
                        }))
                    },
                    Type::Enum(name, variants, _) => {
                        let tag_name = name.strip_prefix("enum ").unwrap_or(name);
                        let variant_idents: Vec<(Ident, Option<i64>)> = variants
                            .iter()
                            .map(|(n, v)| {
                                (
                                    Ident {
                                        name: n.clone(),
                                        span: span.clone(),
                                    },
                                    Some(*v),
                                )
                            })
                            .collect();
                        Some(Decl::EnumDef(crate::ast::EnumDef {
                            name: Ident {
                                name: tag_name.to_string(),
                                span: span.clone(),
                            },
                            variants: variant_idents,
                            span,
                        }))
                    },
                    _ => None,
                };
                self.advance();
                return Some(type_decl.into_iter().collect());
            }
            // 支持 `struct T *a, *b;` 多声明符
            let mut decls = vec![];
            let saved_auto = self.decl_auto_type;
            while let Some(ds) = self.parse_var_or_func(ty.clone(), attrs.clone(), storage) {
                decls.extend(ds);
                if self.cur.kind != TokKind::Comma {
                    break;
                }
                self.advance();
                // 多声明符 (__auto_type a = 1, b = 2;): 恢复 auto 标志供下一声明符使用
                self.decl_auto_type = saved_auto;
            }
            if decls.is_empty() {
                None
            } else {
                Some(decls)
            }
        } else {
            // 将声明开头的属性 (如 __attribute__((vector_size(N))))
            // 提前合并到 decl_attrs, 使 finish_type() 能正确应用
            // vector_size 等类型修饰属性.
            self.decl_attrs.merge(leading_attrs.clone());
            let ty = self.parse_decl_specifiers()?;
            // __GIMPLE: GCC 内部 IR 语法, 跳过整个函数声明
            if self.cur.kind == TokKind::Ident && self.cur.text == "__GIMPLE" {
                while self.cur.kind != TokKind::LBrace
                    && self.cur.kind != TokKind::Semi
                    && self.cur.kind != TokKind::Eof
                {
                    self.advance();
                }
                if self.cur.kind == TokKind::LBrace {
                    self.advance();
                    let mut depth = 1i32;
                    while depth > 0 && self.cur.kind != TokKind::Eof {
                        if self.cur.kind == TokKind::LBrace {
                            depth += 1;
                        } else if self.cur.kind == TokKind::RBrace {
                            depth -= 1;
                        }
                        if depth > 0 {
                            self.advance();
                        }
                    }
                    if self.cur.kind == TokKind::RBrace {
                        self.advance();
                    }
                } else if self.cur.kind == TokKind::Semi {
                    self.advance();
                }
                return Some(vec![]);
            }
            // 单独的 struct/union/enum 定义: `__declspec(...) struct S { int x; };`
            // 解析说明符后类型是 struct/union/enum, 而当前 token 是分号,
            // 发射类型定义声明以便 IR 层保留类型信息 (5.1 修复).
            if matches!(
                ty,
                Type::Struct(_, _, _, _, _) | Type::Union(_, _, _, _, _) | Type::Enum(_, _, _)
            ) && self.cur.kind == TokKind::Semi
            {
                let span = self.cur.span.clone();
                let type_decl = match &ty {
                    Type::Struct(name, fields, _, _, may_alias) => {
                        let tag_name = name.strip_prefix("struct ").unwrap_or(name);
                        Some(Decl::StructDef(crate::ast::StructDef {
                            name: Ident {
                                name: tag_name.to_string(),
                                span: span.clone(),
                            },
                            fields: (**fields).clone(),
                            is_union: false,
                            may_alias: *may_alias,
                            span,
                        }))
                    },
                    Type::Union(name, fields, _, false, may_alias) => {
                        let tag_name = name.strip_prefix("union ").unwrap_or(name);
                        Some(Decl::UnionDef(crate::ast::StructDef {
                            name: Ident {
                                name: tag_name.to_string(),
                                span: span.clone(),
                            },
                            fields: (**fields).clone(),
                            is_union: true,
                            may_alias: *may_alias,
                            span,
                        }))
                    },
                    Type::Enum(name, variants, _) => {
                        let tag_name = name.strip_prefix("enum ").unwrap_or(name);
                        let variant_idents: Vec<(Ident, Option<i64>)> = variants
                            .iter()
                            .map(|(n, v)| {
                                (
                                    Ident {
                                        name: n.clone(),
                                        span: span.clone(),
                                    },
                                    Some(*v),
                                )
                            })
                            .collect();
                        Some(Decl::EnumDef(crate::ast::EnumDef {
                            name: Ident {
                                name: tag_name.to_string(),
                                span: span.clone(),
                            },
                            variants: variant_idents,
                            span,
                        }))
                    },
                    _ => None,
                };
                self.advance();
                return Some(type_decl.into_iter().collect());
            }
            let storage = self.decl_storage;
            // leading_attrs 已在 parse_decl_specifiers 前合并到
            // decl_attrs; finish_type 可能已消费 vector_size,
            // 剩余属性仍保留在 decl_attrs 中.
            let attrs = std::mem::take(&mut self.decl_attrs);
            let mut decls = vec![];
            let saved_auto = self.decl_auto_type;
            while let Some(ds) = self.parse_var_or_func(ty.clone(), attrs.clone(), storage) {
                decls.extend(ds);
                if self.cur.kind != TokKind::Comma {
                    break;
                }
                self.advance();
                // 多声明符 (__auto_type a = 1, b = 2;): 恢复 auto 标志供下一声明符使用
                self.decl_auto_type = saved_auto;
            }
            if decls.is_empty() {
                None
            } else {
                Some(decls)
            }
        }
    }

    fn parse_static_assert(&mut self) -> Option<()> {
        let span = self.cur.span.clone();
        self.advance();
        if !self.expect(TokKind::LParen, "'('") {
            return None;
        }
        let condition = self.parse_expr_bp(2)?;
        // C23 允许省略消息; 默认为 "static assertion failed"
        let mut message = "static assertion failed".to_string();
        if self.cur.kind == TokKind::Comma {
            self.advance();
            if self.cur.kind == TokKind::StringLit {
                let mut buf = String::from_utf8_lossy(&parse_str(&self.cur.text))
                    .trim_end_matches('\0')
                    .to_string();
                self.advance();
                // C 允许相邻字符串字面量拼接: "foo" "bar" → "foobar"
                // 内核的 BUILD_BUG_ON_MSG 宏会用到 "..." " is true" 形式.
                while self.cur.kind == TokKind::StringLit {
                    let more = String::from_utf8_lossy(&parse_str(&self.cur.text))
                        .trim_end_matches('\0')
                        .to_string();
                    buf.push_str(&more);
                    self.advance();
                }
                message = buf;
            } else {
                self.err_here(
                    "E0012",
                    "expected string literal in _Static_assert",
                    Some("the second argument must be a diagnostic string"),
                );
                return None;
            }
        }
        if !self.expect(TokKind::RParen, "')'") {
            return None;
        }
        if !self.expect(TokKind::Semi, "';'") {
            return None;
        }
        // 在求值失败时附加条件表达式文本 (GCC 兼容: 错误消息后追加 "evaluates to <text>")
        let cond_text = format!("{}", const_eval::ExprDebug(&condition));
        // 先按纯 ICE 求；折不动时用当前可见的 const 局部表再折一次 —— GCC 在
        // `-O2` 下会把 `const size_t n = sizeof(arr) - 1;` 这种局部当常量用
        // （`-O0` 不），内核的 `static_assert(label_len <= 255)` 靠的就是它。
        let result = match const_eval::eval(&condition) {
            Err(_) => {
                let visible = self.visible_const_locals();
                const_eval::eval_with_locals(&condition, &visible, self.opts.fenv_access)
            },
            ok => ok,
        };
        match result {
            Ok(0) => {
                // _Static_assert 失败降级为警告以支持内核构建
                if !cond_text.is_empty() && cond_text != "<expr>" {
                    self.diags.push(Diagnostic::warn(
                        "W0010",
                        format!("{} (evaluates to: {})", message, cond_text),
                        span,
                    ));
                } else {
                    self.diags.push(Diagnostic::warn("W0010", message, span));
                }
            },
            Ok(_) => {},
            Err(ConstEvalError::DivisionByZero) => self.diags.push(Diagnostic::err(
                "E0011",
                format!("division by zero in static assertion (evaluates to: {})", cond_text),
                span,
            )),
            Err(_) => self.diags.push(Diagnostic::err(
                "E0011",
                format!("{} (not an integer constant expression: {})", message, cond_text),
                span,
            )),
        }
        Some(())
    }

    /// 将 `_DECLARE_STATIC_KEY_0(name)` / `_1(name)` 及
    /// `_DECLARE_STATIC_KEY_IS_ENABLED(cfg)(name)` 补全为 Linux jump_label 外部声明。
    fn parse_static_key_decl(&mut self) -> Option<Vec<Decl>> {
        let span = self.cur.span.clone();
        let macro_name = self.cur.text.clone();
        self.advance();
        // __PASTE 未完全展开时残留 _DECLARE_STATIC_KEY_IS_ENABLED(cfg)(name)
        let enabled = if macro_name == "_DECLARE_STATIC_KEY_IS_ENABLED" {
            if self.cur.kind == TokKind::LParen {
                self.advance();
                while self.cur.kind != TokKind::RParen && self.cur.kind != TokKind::Eof {
                    self.advance();
                }
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                }
            }
            false
        } else {
            let suffix = macro_name.strip_prefix("_DECLARE_STATIC_KEY_")?;
            match suffix {
                "0" => false,
                "1" => true,
                _ => {
                    self.err_here(
                        "E0001",
                        format!("unknown static key macro '{macro_name}'"),
                        Some("expected _DECLARE_STATIC_KEY_0 or _DECLARE_STATIC_KEY_1"),
                    );
                    return None;
                },
            }
        };
        let struct_name = if enabled { "static_key_true" } else { "static_key_false" };
        if !self.struct_defs.contains_key(struct_name) {
            self.struct_defs
                .insert(struct_name.to_string(), (Arc::new(vec![]), false, 4, false, false));
        }
        if !self.expect(TokKind::LParen, "'('") {
            return None;
        }
        let name = if self.cur.kind == TokKind::Ident {
            let ident = Ident {
                name: self.cur.text.clone(),
                span: self.cur.span.clone(),
            };
            self.advance();
            ident
        } else {
            self.err_here("E0001", "expected identifier in static key declaration", None);
            return None;
        };
        if !self.expect(TokKind::RParen, "')'") {
            return None;
        }
        if !self.expect(TokKind::Semi, "';'") {
            return None;
        }
        let ty = Type::Struct(struct_name.to_string(), Arc::new(vec![]), 8, false, false);
        self.globals.insert(name.name.clone(), ty.clone());
        Some(vec![Decl::Var(VarDecl {
            ty,
            name,
            init: None,
            span,
            is_extern: true,
            is_static: false,
            section: None,
            alignment: None,
            is_weak: false,
            visibility: None,
            is_unused: false,
            register_name: None,
            home: None,
            cleanup_fn: None,
            is_thread_local: false,
            no_sanitize: vec![],
            alias_name: None,
            copy_fn: None,
            is_retain: false,
            is_used_attr: false,
            quals: QualifierFlags::NONE,
            addr_space: AddrSpace::None,
            tls_model: None,
            asm_label: None,
        })])
    }

    fn parse_var_or_func(
        &mut self,
        ty: Type,
        leading_attrs: ParsedAttrs,
        storage: StorageClass,
    ) -> Option<Vec<Decl>> {
        // __auto_type/C23 auto: parse_type_mode 设置了 decl_auto_type 标志,
        // 在此立即归属给当前声明符并清除, 防止 init 表达式内嵌套声明
        // (如语句表达式中的局部变量) 误消费该标志
        let auto_owned = self.decl_auto_type;
        self.decl_auto_type = false;
        // 本声明符的属性暂存从零开始：上一层声明符（多声明符列表里的前一个名字）
        // 累积的属性不得传染给下一个。
        self.declarator_attrs = ParsedAttrs::default();
        // 函数指针声明/定义: type (*name)(params)
        // (* 表示这不是普通变量名, 而是函数指针声明
        if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Star {
            self.advance(); // (
            self.advance(); // *
            return self.parse_func_ptr_inner(ty, leading_attrs, storage);
        }
        // 函数指针带属性: type (__attribute__((...)) *name)(params)
        // `(` 后跟 `__attribute__` 而非 `*`, 需跳过属性后判断
        if self.cur.kind == TokKind::LParen
            && self.peek.kind == TokKind::Ident
            && self.peek.text == "__attribute__"
        {
            self.advance(); // (
            let inner_attrs = self.parse_attributes();
            if self.cur.kind == TokKind::Star {
                // 确认是函数指针: (__attribute__(...) *name)
                let merged = Self::merge_attrs(leading_attrs, inner_attrs);
                self.advance(); // *
                return self.parse_func_ptr_inner(ty, merged, storage);
            }
            // 不是函数指针, 继续正常声明流程 (属性已消费)
        }
        // 函数指针带段寄存器限定符: type (__seg_fs/__seg_gs *name)(params)
        // `(` 后跟段寄存器限定符 (x86 per-cpu 访问) 而非 `*`.
        // 与函数指针带属性同构, 只是限定符在 * 之前.
        if self.cur.kind == TokKind::LParen
            && self.peek.kind == TokKind::Ident
            && matches!(
                self.peek.text.as_str(),
                "__seg_fs" | "__seg_gs" | "__seg_cs" | "__seg_ds" | "__seg_es" | "__seg_ss"
            )
        {
            self.advance(); // (
            self.skip_ptr_qualifiers(); // 跳过 __seg_* 限定符
            if self.cur.kind == TokKind::Star {
                self.advance(); // *
                return self.parse_func_ptr_inner(ty, leading_attrs, storage);
            }
            // 不是函数指针, 继续正常声明流程 (限定符已消费)
        }
        // 限定符在基类型与 * 之间 (如 const, __seg_gs 等)
        // 先捕获基本类型后的属性 (如 void __attribute__((used)) func()),
        // 再跳过指针限定符 (skip_ptr_qualifiers 会丢弃属性, 故须先捕获),
        // 最后再捕获限定符后可能残留的属性 (如 void const __attribute__((used)) *p).
        let mid_attrs = self.parse_attributes();
        // 限定符在基类型与 * 之间: `T const *p` 中 const 属于 pointed-to 类型
        // 保存当前 decl_quals, 在 skip_ptr_qualifiers 后恢复
        let saved_dq = self.decl_quals;
        self.skip_ptr_qualifiers();
        // 如果后面有 *, 则 skip_ptr_qualifiers 消费的限定符属于 pointed-to 类型
        // 如果后面没有 *, 则限定符属于变量本身
        if self.cur.kind == TokKind::Star {
            // 有限定符在 * 之前: 属于 pointed-to 类型, 不属于变量
            self.decl_quals = saved_dq;
        }
        // 否则: skip_ptr_qualifiers 设置的 decl_quals 属于变量, 保留
        let mid_attrs = Self::merge_attrs(mid_attrs, self.parse_attributes());
        // 限定符归属在 `parse_ptr_suffix` 里统一处理（它与
        // `parse_ptr_suffix_with_quals` 已合成一份实现），这里不再特殊分支。
        let ty = self.parse_ptr_suffix(ty);
        // 函数指针: void * (*name)(params) — * 已被 parse_ptr_suffix 吃掉, 现在是 (
        if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Star {
            self.advance(); // (
            self.advance(); // *
            let merged = Self::merge_attrs(leading_attrs, mid_attrs);
            return self.parse_func_ptr_inner(ty, merged, storage);
        }
        // 函数指针: void *(__attribute__((...)) *name)(params)
        // 上面的属性分支（约 4185 行）在 parse_ptr_suffix **之前**检查, 基类型
        // 本身就是指针时那里 cur 还是 `*`, 检查落空; 吃掉基类型 `*` 后 `(` 才
        // 露出来。站点: `efi_char16_t *(__efiapi *convert_...)(...)`
        // （efistub.h:184/187/202/204, `__efiapi` = `__attribute__((ms_abi))`）。
        if self.paren_decl_attr_ahead() {
            let sv = self.save_parse_state();
            self.advance(); // (
            let inner_attrs = self.parse_attributes();
            self.skip_ptr_qualifiers();
            if self.cur.kind == TokKind::Star {
                self.advance(); // *
                let merged =
                    Self::merge_attrs(Self::merge_attrs(leading_attrs, mid_attrs), inner_attrs);
                return self.parse_func_ptr_inner(ty, merged, storage);
            }
            // 括号内没有 `*`: 只是给名字加属性, 交回下面的声明符路径。
            self.restore_parse_state(&sv);
        }
        // 解析变量/函数名前的 __attribute__: 如 int __attribute__((unused)) x;
        // 并把指针链里撞到的属性（`int *__weak f(void)`）一并合进来。
        let mut pre_attrs = Self::merge_attrs(
            Self::merge_attrs(Self::merge_attrs(leading_attrs, mid_attrs), self.parse_attributes()),
            std::mem::take(&mut self.declarator_attrs),
        );
        self.skip_asm_label();
        // __asm__ 后的 __attribute__: 如 var __asm__("name") __attribute__((visibility("hidden")))
        pre_attrs = Self::merge_attrs(pre_attrs, self.parse_attributes());
        // 括号包函数名防宏展开: size_t (htab_size) (htab_t h)
        // 也处理括号化声明符: int *(p[25]) 等价于 int *p[25]
        let name = if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::LParen {
            // 多层括号包裹的声明符组: `void ((g));`, `cb ((fp));` 等。
            // C 允许声明符整体加任意层括号, 递归解析后通过 paren_decl_ty
            // 把完整类型传给后续声明逻辑。
            let sv = self.save_parse_state();
            match self.try_parse_paren_decl_group(ty.clone(), true) {
                // 常规路径: 括号组 (含函数后缀) 成功解析且其后不是函数体
                Some((pty, Some(id))) if self.cur.kind != TokKind::LBrace => {
                    self.paren_decl_ty = Some(pty);
                    id
                },
                // 括号组后紧跟函数体: 函数定义 (如 `int ((f))(int) { }`)。
                // 参数后缀已在试探中消费, 回滚到声明符起点后改用不消费
                // 后缀的模式, 让后续通用声明路径统一处理参数与函数体。
                Some((_, Some(_))) => {
                    self.restore_parse_state(&sv);
                    match self.try_parse_paren_decl_group(ty.clone(), false) {
                        Some((pty, Some(id))) => {
                            self.paren_decl_ty = Some(pty);
                            id
                        },
                        _ => self.parse_ident()?,
                    }
                },
                Some((_, None)) | None => {
                    self.restore_parse_state(&sv);
                    self.parse_ident()?
                },
            }
        } else if self.paren_decl_attr_ahead() {
            // 括号里先属性后名字: `void *(__attribute__((unused)) p)`。基类型
            // 不带 `*` 的形式已在上面被属性分支吃掉外层 `(`, 这里接住带 `*` 的那一种。
            self.advance(); // (
            self.skip_attributes();
            self.skip_ptr_qualifiers();
            let id = self.parse_ident()?;
            if !self.expect(TokKind::RParen, "')'") {
                return None;
            }
            id
        } else if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Ident {
            self.advance(); // (
            let id = self.parse_ident()?;
            // 检查是否是括号化声明符: (name[...]) 或 (name(...))
            if self.cur.kind == TokKind::LBracket || self.cur.kind == TokKind::LParen {
                // 括号化声明符: 恢复状态, 让后续逻辑处理
                // 但我们需要先消费外层 (, 解析 name, 然后在 name 后处理 [ 或 (
                // 不能简单恢复, 因为 ( 已消费. 改为: 直接在此处理数组/函数后缀
                if self.cur.kind == TokKind::LBracket {
                    // 括号化数组声明符: int *(p[25])
                    // ty 已经是 int*, 需要包装为 array
                    let mut arr_ty = ty.clone();
                    let mut arr_sizes = Vec::new();
                    while self.cur.kind == TokKind::LBracket {
                        self.advance();
                        let arr_size = if self.cur.kind != TokKind::RBracket {
                            let e = self.parse_expr()?;
                            if let Ok(v) = crate::const_eval::eval(&e) {
                                ArraySize::Const(v.max(0) as usize)
                            } else {
                                match &e {
                                    Expr::Int { v, .. } => ArraySize::Const(*v as usize),
                                    _ => ArraySize::Var(Box::new(e)),
                                }
                            }
                        } else {
                            ArraySize::Const(0)
                        };
                        if !self.expect(TokKind::RBracket, "']'") {
                            return None;
                        }
                        arr_sizes.push(arr_size);
                    }
                    for sz in arr_sizes.into_iter().rev() {
                        arr_ty = Type::Array(Box::new(arr_ty.into()), sz);
                    }
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    // 返回特殊标记: 使用空名, 但设置 ty 为数组类型
                    // 后续代码会用 name_for_decl 和 ty
                    // 我们需要一种方式把 arr_ty 传出去
                    // 简单方案: 把 arr_ty 存到一个临时变量, 后面覆盖 ty
                    // 但 ty 是函数参数... 改为: 返回 id, 并在外部处理
                    // 实际上这里可以直接返回 id, 然后让后续 array 逻辑不再触发
                    // 因为 array 已经在 parens 内解析完了
                    // 但问题是 ty 不可变... 需要用 unsafe 或重构
                    // 最简方案: 把解析完的 arr_ty 通过一个字段传出
                    // 或者: 在此处直接构造 VarDecl 返回
                    // 为了最小改动, 使用 self 的一个临时字段
                    self.paren_decl_ty = Some(arr_ty);
                    id
                } else if self.cur.kind == TokKind::LParen {
                    // 括号化函数声明符: int (name(params))
                    // 参数表由后面的通用路径解析（需要它来构造 Func 类型与形参名），
                    // 这里只登记「参数表后还要吃一个 )」；见字段注释。
                    self.paren_decl_params_close += 1;
                    id
                } else {
                    id
                }
            } else {
                // 普通 (name) 形式
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                id
            }
        } else if self.cur.kind == TokKind::LParen && self.peek.kind != TokKind::Star {
            // 无名函数定义: int () { ... } — IR 阶段报 E1002
            Ident {
                name: String::new(),
                span: self.cur.span.clone(),
            }
        } else {
            self.parse_ident()?
        };
        // C23 [[attributes]]: 在变量/函数名后出现，静默跳过
        self.parse_std_attributes();
        // 变量名后的 __asm__ 和 __attribute__: 如 type name __asm__("label") __attribute__((visibility("hidden")))
        // register asm("rN"): 变量名后的 asm 标签属于寄存器绑定, 需要保存
        // 到 register_name 而非当作普通 asm 标签丢弃。普通变量的 asm 标签
        // 留给后续声明处理路径 (约 4074 行) 设置 asm_label。
        let is_register_asm = storage.is_register
            && matches!(self.cur.kind, TokKind::Ident)
            && matches!(self.cur.text.as_str(), "__asm__" | "asm")
            && self.peek.kind == TokKind::LParen;
        if is_register_asm {
            if let Some(asm_label) = self.skip_asm_label() {
                pre_attrs.register_name = Some(asm_label);
            }
        }
        let trailing_attrs = self.parse_attributes();
        // 合并尾随属性到 pre_attrs (如 int b __attribute__((alias("a"))))
        pre_attrs = Self::merge_attrs(pre_attrs, trailing_attrs);
        let sp = name.span.clone();
        let name_for_decl = name.clone();
        // 括号化声明符: 如果 paren_decl_ty 被设置, 覆盖 ty
        let mut ty = ty;
        if let Some(paren_ty) = self.paren_decl_ty.take() {
            ty = paren_ty;
        }
        if self.cur.kind == TokKind::LParen {
            self.advance();
            let params = self.parse_params()?;
            if !self.expect(TokKind::RParen, "')'") {
                return None;
            }
            // `R (f(params))`：参数表外还有一层配对括号。`(name(params))` 与
            // `(name)(params)` 等价，这一层在 `(name` 分支里没被消费。
            for _ in 0..std::mem::take(&mut self.paren_decl_params_close) {
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
            }
            // Save the variadic flag: parse_block below may call parse_params()
            // again for nested function pointer types in the body, which resets
            // last_variadic. We need to preserve the function's own variadicity.
            let saved_is_variadic = self.last_variadic;
            // K&R 风格函数: 参数后跟类型声明, 然后是函数体
            let mut is_old_style = false;
            let params = if (params.is_empty() || params.iter().all(|p| p.ty == Type::Int))
                && self.cur.kind != TokKind::LBrace
                && self.cur.kind != TokKind::Semi
                && self.is_type_start()
                && !(self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__")
            {
                is_old_style = true;
                // 解析 K&R 参数类型声明
                let mut kr_params = params;
                while self.is_type_start() && self.cur.kind != TokKind::LBrace {
                    let parsed_ty = self.parse_type()?;
                    // parse_type() 会消费指针后缀 (如 `int *` → Ptr(Int)).
                    // 但在 K&R 声明 `int *out, lo, hi;` 中, `*` 只属于 `out`,
                    // 不属于 `lo` 或 `hi`. 因此需要分离基础类型和指针层数.
                    let (true_base_ty, ptr_levels) = {
                        let mut ty = parsed_ty;
                        let mut levels: i32 = 0;
                        while let Type::Ptr(inner) = ty {
                            ty = inner.base.clone();
                            levels += 1;
                        }
                        (ty, levels)
                    };
                    let base_ty = true_base_ty.clone();
                    // 第一个声明符: 类型含指针/数组后缀
                    if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Star {
                        // 函数指针声明符: type (*name)(params) / type (**name)()
                        self.advance(); // (
                        self.advance(); // *
                                        // 解析额外的 * 层 (如 int (**foo)())
                        let mut decl_ty = base_ty.clone();
                        while self.cur.kind == TokKind::Star {
                            self.advance();
                            decl_ty = Type::Ptr(Box::new(decl_ty.into()));
                        }
                        self.skip_ptr_qualifiers();
                        self.parse_attributes();
                        let kr_name = if self.cur.kind == TokKind::Ident {
                            let n = self.cur.text.clone();
                            self.advance();
                            Some(n)
                        } else {
                            None
                        };
                        self.expect(TokKind::RParen, "')'");
                        // 外层函数参数列表
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            let fparams = self.parse_params().unwrap_or_default();
                            self.expect(TokKind::RParen, "')'");
                            decl_ty = Type::Func(
                                Box::new(decl_ty.into()),
                                fparams.iter().map(|p| p.ty.clone().into()).collect(),
                            );
                        }
                        // 外层数组后缀
                        if self.cur.kind == TokKind::LBracket {
                            decl_ty = self.parse_array_suffix(decl_ty);
                        }
                        decl_ty = Type::Ptr(Box::new(decl_ty.into()));
                        if let Some(ref kr_name_str) = kr_name {
                            for p in &mut kr_params {
                                if let Some(n) = &p.name {
                                    if n.name == *kr_name_str {
                                        p.ty = decl_ty.clone();
                                    }
                                }
                            }
                        }
                    } else if self.cur.kind == TokKind::Ident {
                        let name = self.cur.text.clone();
                        self.advance();
                        // 第一个声明符获得 parse_type() 消费的指针层 + 可能的数组后缀
                        let mut decl_ty = true_base_ty.clone();
                        // 重新应用 parse_type() 消费的指针
                        for _ in 0..ptr_levels {
                            decl_ty = Type::Ptr(Box::new(decl_ty.clone().into()));
                        }
                        if self.cur.kind == TokKind::LBracket {
                            decl_ty = self.parse_array_suffix(decl_ty);
                        }
                        for p in &mut kr_params {
                            if let Some(n) = &p.name {
                                if n.name == name {
                                    p.ty = decl_ty.clone();
                                }
                            }
                        }
                    }
                    // 后续声明符: , *name 或 , name[] 共享同一基础类型
                    while self.cur.kind == TokKind::Comma {
                        self.advance();
                        // 解析额外的指针/数组后缀
                        let mut decl_ty = base_ty.clone();
                        decl_ty = self.parse_ptr_suffix(decl_ty);
                        decl_ty = self.parse_array_suffix(decl_ty);
                        if self.cur.kind == TokKind::Ident {
                            let name = self.cur.text.clone();
                            self.advance();
                            for p in &mut kr_params {
                                if let Some(n) = &p.name {
                                    if n.name == name {
                                        p.ty = decl_ty.clone();
                                    }
                                }
                            }
                        }
                    }
                    if self.cur.kind == TokKind::Semi {
                        self.advance();
                    }
                }
                kr_params
            } else {
                params
            };
            // 函数声明后: 解析 __attribute__ 和 __asm__ 标签
            let post_attrs = self.skip_post_decl_modifiers();
            let mut attrs = Self::merge_attrs(pre_attrs, post_attrs);

            // 如果是函数定义(有函数体)，从之前的声明中继承属性
            // 特别是 no_instrument 等关键属性必须从声明继承到定义
            if let Some(prev_attrs) = self.func_decl_attrs.get(&name_for_decl.name) {
                // 从声明继承关键属性（如果定义时没有显式设置）
                if !attrs.no_instrument && prev_attrs.no_instrument {
                    attrs.no_instrument = true;
                }
                // `int w(void) __weak;` + 不带属性的定义：gcc 把该符号当弱定义发，
                // 不继承就会发成 GLOBAL，与别的 TU 里的强定义撞成 multiple definition。
                if !attrs.is_weak && prev_attrs.is_weak {
                    attrs.is_weak = true;
                }
                // 可以继承其他关键属性...
            }

            // 保存或更新函数声明的属性（用于后续定义继承）
            self.func_decl_attrs
                .insert(name_for_decl.name.clone(), attrs.clone());

            // 进入函数: 从全局变量表恢复, 清除局部变量
            let func_ty = Type::Func(
                Box::new(ty.clone().into()),
                params.iter().map(|p| p.ty.clone().into()).collect(),
            );
            // 检测是否是嵌套函数 (在外层函数体内)
            let is_nested_func = self.in_function;
            let parent_locals = if is_nested_func {
                let mut snap = self.locals.snapshot();
                snap.last_mut()
                    .unwrap()
                    .insert(name_for_decl.name.clone(), func_ty.clone());
                snap
            } else {
                vec![]
            };
            if !is_nested_func {
                // Store both type and alignment for potential forward decl -> def merge
                self.globals
                    .insert(name_for_decl.name.clone(), func_ty.clone());
                // Only set alignment from forward declaration if not already present
                // (avoid overwriting with default from definition without attributes)
                self.func_alignments
                    .entry(name_for_decl.name.clone())
                    .or_insert(attrs.alignment.unwrap_or(8).max(1));
            }
            // 非嵌套函数: 清空 locals, 让 lookup_ident_type 回退到 globals。
            // 嵌套函数: 保留父作用域链 — 函数体解析期间必须能看到父函数
            // 局部变量与先前定义的兄弟嵌套函数 (GCC 语义), 否则类型解析
            // 会误报 implicit declaration 并误判引用类型。
            if !is_nested_func {
                self.locals.clear();
                // var_quals 也需清理: 否则上一个函数内的 const 局部变量
                // (如 static const unsigned char x[]) 的限定符会泄漏到
                // 下一个函数同名参数 (如 u64 x), 导致误报 E0030.
                // 注意不能「只保留 depth<=1」— 函数体顶层的局部变量同样登记在
                // depth==1，留着就正好是这里要防的泄漏。文件作用域的限定符
                // 另存于 `global_var_quals`，供 _Generic 退化使用。
                self.var_quals.clear();
                // const 局部值表同理: 旧函数的值不能成为新函数里同名的「常量」。
                self.const_locals.clear();
            } else {
                // 形参入独立作用域, 与父帧隔离; 自身名入作用域支持递归调用
                self.locals.push_scope();
                self.locals
                    .insert(name_for_decl.name.clone(), func_ty.clone());
            }
            self.in_function = true;
            let saved_func = self.current_function.replace(name_for_decl.name.clone());
            // 形参只对函数**定义**的 body 有意义。没有 body 的声明（原型）里
            // 参数名的作用域到 `)` 就结束了，插进 locals 只会残留成后续同名
            // 全局声明的错误类型（参见 retain_globals 的注释）。
            if self.cur.kind == TokKind::LBrace {
                for p in &params {
                    if let Some(nm) = &p.name {
                        self.locals.insert(nm.name.clone(), p.ty.clone());
                    }
                }
            }
            let body = if self.cur.kind == TokKind::LBrace {
                self.advance();
                let b = self.parse_block();
                if !self.expect(TokKind::RBrace, "'}'") {
                    return None;
                }
                Some(b)
            } else {
                // 函数声明 (无 body): 期待 ';' 或 ',' (多声明符如 void f(), g();)
                if self.cur.kind == TokKind::Semi {
                    self.advance();
                } else if self.cur.kind != TokKind::Comma
                    && !self.expect(TokKind::Semi, "';' or '{'")
                {
                    return None;
                }
                None
            };
            // Restore the variadic flag that was saved before parse_block().
            // parse_block may call parse_params() for nested function pointer
            // types, which resets last_variadic to false.
            self.last_variadic = saved_is_variadic;
            // 恢复外层函数的 in_function 状态
            let nonnull_params = Self::resolve_nonnull_params(&params, &attrs);
            if is_nested_func {
                // 将嵌套函数体内的 locals 展平为单 HashMap (供 collect_upvars 使用)
                // 仅展平本函数自己的作用域 (参数 + 函数体), 跳过解析期间
                // 可见的父作用域链 — 否则父变量会被误认为局部变量,
                // upvar 捕获判定 (不在 child_flat 但在 parent_flat) 失效
                let child_flat = {
                    let mut m = HashMap::new();
                    for scope in self.locals.scopes.iter().skip(parent_locals.len()) {
                        for (k, v) in scope {
                            m.insert(k.clone(), v.clone());
                        }
                    }
                    m
                };
                self.locals.restore(parent_locals.clone());
                self.in_function = true;
                // 将 parent_locals 展平; 剔除函数类型条目 (兄弟嵌套函数
                // 是可见的函数声明而非可捕获的变量, 不应作为 upvar 捕获)
                let parent_flat = {
                    let mut m = HashMap::new();
                    for scope in &parent_locals {
                        for (k, v) in scope {
                            if !matches!(v, Type::Func(_, _)) {
                                m.insert(k.clone(), v.clone());
                            }
                        }
                    }
                    m
                };
                // 检测嵌套函数捕获的外层变量
                let upvars = {
                    let mut captured = Vec::new();
                    if let Some(ref b) = body {
                        Self::collect_upvars(&b.items, &child_flat, &parent_flat, &mut captured);
                    }
                    // VLA 形参维度表达式 (int a[2][++N]) 也可能捕获外层
                    // 变量: 维度表达式在形参类型里而不在函数体里,
                    // collect_upvars 看不到, 但序言求值 (++N 副作用) 需要
                    // 静态链访问 N (pr22061-3/4)
                    for p in &params {
                        Self::collect_upvars_param(p, &child_flat, &parent_flat, &mut captured);
                    }
                    captured
                };
                // 函数声明后不再解析额外属性 (避免吞掉下一个声明的属性)
                // #pragma weak name 在 codegen 体现为 STB_WEAK 绑定
                // 嵌套函数/函数原型返回外层作用域时必须恢复 `current_function`：
                // 内核 `BUILD_BUG_ON` 会展开成函数体内的
                // `extern void __compiletime_assert_NNN(void);`，它走的就是
                // is_nested_func 分支。旧代码只在非嵌套分支恢复，于是外层函数的
                // `__func__` 被改写成断言桩名（kobject 调试日志里的
                // `__compiletime_assert_509`）。
                self.current_function = saved_func;
                let pragma_weak = self.is_weak_symbol(&name_for_decl.name);
                if attrs.is_nodiscard {
                    self.nodiscard_fns.insert(name_for_decl.name.clone());
                }

                // Pre-compute alignment before creating FuncDecl
                let resolved_alignment = Some(
                    self.func_alignments
                        .get(&name_for_decl.name)
                        .map(|&forward_align| {
                            let def_align = attrs.alignment.unwrap_or(8).max(1);
                            // Prefer larger alignment
                            forward_align.max(def_align)
                        })
                        .unwrap_or_else(|| attrs.alignment.unwrap_or(8).max(1)),
                );

                Some(vec![Decl::Func(FuncDecl {
                    ret_ty: ty,
                    name: name_for_decl,
                    params,
                    nonnull_params,
                    body,
                    span: sp,
                    is_extern: storage.is_extern,
                    is_static: storage.is_static,
                    section: attrs.section,
                    alignment: resolved_alignment,
                    is_weak: attrs.is_weak || pragma_weak,
                    visibility: attrs.visibility,
                    is_unused: attrs.is_unused,
                    is_cold: attrs.is_cold,
                    is_hot: attrs.is_hot,
                    is_noinline: attrs.is_noinline,
                    is_always_inline: attrs.is_always_inline,
                    is_inline: attrs.is_inline,
                    is_variadic: self.last_variadic,
                    is_constructor: attrs.is_constructor,
                    is_destructor: attrs.is_destructor,
                    alias_name: attrs.alias_name.clone().or(attrs.copy_fn.clone()),
                    is_nested: is_nested_func,
                    upvars,
                    is_old_style,
                    format_kind: attrs.format_kind,
                    format_string_idx: attrs.format_string_idx,
                    format_first_arg: attrs.format_first_arg,
                    no_sanitize: attrs.no_sanitize.clone(),
                    target_clones: attrs.target_clones.clone(),
                    returns_nonnull: attrs.returns_nonnull,
                    ctor_priority: attrs.ctor_priority,
                    dtor_priority: attrs.dtor_priority,
                    is_retain: attrs.is_retain,
                    is_used_attr: attrs.is_used,
                    is_flatten: attrs.is_flatten,
                    error_msg: attrs.error_msg.clone(),
                    warning_msg: attrs.warning_msg.clone(),
                    deprecated_msg: attrs.deprecated_msg.clone(),
                    ifunc_resolver: attrs.ifunc_resolver.clone(),
                    asm_output_template: attrs.asm_output_template.clone(),
                    is_global: attrs.is_global,
                    is_device: attrs.is_device,
                    is_host: attrs.is_host,
                    is_naked: attrs.is_naked,
                    is_noreturn: attrs.is_noreturn,
                    is_pure: attrs.is_pure,
                    is_const_attr: attrs.is_const_attr,
                    returns_twice: attrs.returns_twice,
                    no_instrument: attrs.no_instrument,
                    is_malloc: attrs.is_malloc,
                    malloc_dealloc: attrs.malloc_dealloc.clone(),
                    malloc_dealloc_argno: attrs.malloc_dealloc_argno,
                    alloc_size: attrs.alloc_size,
                    assume_aligned: attrs.assume_aligned,
                    warn_unused_result: attrs.warn_unused_result,
                    is_sentinel: attrs.is_sentinel,
                    format_arg_idx: attrs.format_arg_idx,
                    is_nodiscard: attrs.is_nodiscard,
                    asm_label: attrs.asm_label.clone(),
                })])
            } else {
                // 非嵌套函数: 用 retain 移除函数体内新增的局部条目, 避免 O(n) 克隆 globals
                self.locals.retain_globals(&self.globals);
                self.in_function = false;
                // 恢复外层 current_function
                self.current_function = saved_func;
                let pragma_weak = self.is_weak_symbol(&name_for_decl.name);
                if attrs.is_nodiscard {
                    self.nodiscard_fns.insert(name_for_decl.name.clone());
                }

                // Pre-compute alignment before creating FuncDecl
                let resolved_alignment = Some(
                    self.func_alignments
                        .get(&name_for_decl.name)
                        .map(|&forward_align| {
                            let def_align = attrs.alignment.unwrap_or(8).max(1);
                            // Prefer larger alignment
                            forward_align.max(def_align)
                        })
                        .unwrap_or_else(|| attrs.alignment.unwrap_or(8).max(1)),
                );

                Some(vec![Decl::Func(FuncDecl {
                    ret_ty: ty,
                    name: name_for_decl,
                    params,
                    nonnull_params,
                    body,
                    span: sp,
                    is_extern: storage.is_extern,
                    is_static: storage.is_static,
                    section: attrs.section,
                    alignment: resolved_alignment,
                    is_weak: attrs.is_weak || pragma_weak,
                    visibility: attrs.visibility,
                    is_unused: attrs.is_unused,
                    is_cold: attrs.is_cold,
                    is_hot: attrs.is_hot,
                    is_noinline: attrs.is_noinline,
                    is_always_inline: attrs.is_always_inline,
                    is_inline: attrs.is_inline,
                    is_variadic: self.last_variadic,
                    is_constructor: attrs.is_constructor,
                    is_destructor: attrs.is_destructor,
                    alias_name: attrs.alias_name.clone().or(attrs.copy_fn.clone()),
                    is_nested: false,
                    upvars: vec![],
                    is_old_style,
                    format_kind: attrs.format_kind,
                    format_string_idx: attrs.format_string_idx,
                    format_first_arg: attrs.format_first_arg,
                    no_sanitize: attrs.no_sanitize.clone(),
                    target_clones: attrs.target_clones.clone(),
                    returns_nonnull: attrs.returns_nonnull,
                    ctor_priority: attrs.ctor_priority,
                    dtor_priority: attrs.dtor_priority,
                    is_retain: attrs.is_retain,
                    is_used_attr: attrs.is_used,
                    is_flatten: attrs.is_flatten,
                    error_msg: attrs.error_msg.clone(),
                    warning_msg: attrs.warning_msg.clone(),
                    deprecated_msg: attrs.deprecated_msg.clone(),
                    ifunc_resolver: attrs.ifunc_resolver.clone(),
                    asm_output_template: attrs.asm_output_template.clone(),
                    is_global: attrs.is_global,
                    is_device: attrs.is_device,
                    is_host: attrs.is_host,
                    is_naked: attrs.is_naked,
                    is_noreturn: attrs.is_noreturn,
                    is_pure: attrs.is_pure,
                    is_const_attr: attrs.is_const_attr,
                    returns_twice: attrs.returns_twice,
                    no_instrument: attrs.no_instrument,
                    is_malloc: attrs.is_malloc,
                    malloc_dealloc: attrs.malloc_dealloc.clone(),
                    malloc_dealloc_argno: attrs.malloc_dealloc_argno,
                    alloc_size: attrs.alloc_size,
                    assume_aligned: attrs.assume_aligned,
                    warn_unused_result: attrs.warn_unused_result,
                    is_sentinel: attrs.is_sentinel,
                    format_arg_idx: attrs.format_arg_idx,
                    is_nodiscard: attrs.is_nodiscard,
                    asm_label: attrs.asm_label.clone(),
                })])
            }
        } else if self.cur.kind == TokKind::LBracket {
            let mut arr_ty = ty;
            // 多维数组从内向外结合 (C11 6.7.6.2p4): `T a[2][8]` 是
            // "2 个 T[8]", 收集维度后反转包裹, 与函数指针数组一致.
            let mut arr_sizes = Vec::new();
            while self.cur.kind == TokKind::LBracket {
                self.advance();
                let arr_size = if self.cur.kind != TokKind::RBracket {
                    let e = self.parse_expr()?;
                    // 整型常量表达式按标准折叠为编译期常量, 否则保留为 VLA
                    if let Ok(v) = crate::const_eval::eval(&e) {
                        ArraySize::Const(v.max(0) as usize)
                    } else {
                        match &e {
                            Expr::Int { v, .. } => ArraySize::Const(*v as usize),
                            _ => ArraySize::Var(Box::new(e)),
                        }
                    }
                } else {
                    ArraySize::Const(0)
                };
                if !self.expect(TokKind::RBracket, "']'") {
                    return None;
                }
                arr_sizes.push(arr_size);
            }
            for sz in arr_sizes.into_iter().rev() {
                arr_ty = Type::Array(Box::new(arr_ty.into()), sz);
            }
            let mut arr_attrs = pre_attrs.clone();
            arr_attrs.merge(self.parse_attributes());
            if let Some(asm_label) = self.skip_asm_label() {
                if storage.is_register && arr_attrs.register_name.is_none() {
                    arr_attrs.register_name = Some(asm_label);
                } else {
                    arr_attrs.asm_label = Some(asm_label);
                }
            }
            // 初始化器可引用当前声明符自身 (如 E e[2] = { {0, &e[1]}, ... })。
            // 必须在 parse_expr_bp 之前注册类型, 否则 lookup_ident_type
            // 查不到 "e" 返回默认 int_t(), 导致 &e[1] 中 Index 元素类型被
            // 当作 int, stride=4 而非 struct E 的 16 字节 (pr39100)。
            let mut decl_q: Option<QualifierFlags> = None;
            if !name_for_decl.name.is_empty() {
                self.locals
                    .insert(name_for_decl.name.clone(), arr_ty.clone());
                let var_q = if matches!(arr_ty, Type::Ptr(_)) {
                    self.decl_quals
                } else {
                    self.spec_quals | self.decl_quals
                };
                self.register_var_qual(&name_for_decl.name, var_q);
                decl_q = Some(var_q);
            }
            let init = if matches!(self.cur.kind, TokKind::Assign | TokKind::LBrace) {
                // C23 允许省略 '=' 的大括号初始化: int a[] {1,2,3}
                // 注意: '{' 不能在这里吃掉, 必须交给 parse_expr 的 InitList 分支处理
                if self.cur.kind == TokKind::Assign {
                    self.advance();
                }
                Some(self.parse_expr_bp(2)?)
            } else {
                None
            };
            // const 局部的常量初值登记（_Static_assert 用，见 `register_const_value`）。
            // 必须在 parse_expr_bp 之前拿到限定符：初始化解里可能有语句表达式，
            // 内层声明会改写 spec_quals/decl_quals。
            if let (Some(q), Some(init_expr)) = (decl_q, init.as_ref()) {
                self.register_const_value(&name_for_decl.name, q, init_expr);
            }
            // 从初始化器补齐不完整维度：`data[] = {1,2,3}` → `data[3]`，
            // `char s[] = "str"` → 带 NUL 的长度。规则本体在
            // `ast::deduce_incomplete_array_dim`（单一真源，brace elision 按
            // `init_scalar_capacity` 分组，pr80622），括号声明符那两条分支共用它。
            arr_ty = crate::ast::deduce_incomplete_array_dim(arr_ty, init.as_ref());
            self.locals
                .insert(name_for_decl.name.clone(), arr_ty.clone());
            if !self.in_function {
                self.globals
                    .insert(name_for_decl.name.clone(), arr_ty.clone());
            }
            if self.cur.kind != TokKind::Comma && !self.expect(TokKind::Semi, "';'") {
                return None;
            }
            Some(vec![Decl::Var(VarDecl {
                ty: arr_ty,
                name: name_for_decl,
                init,
                span: sp,
                is_extern: storage.is_extern,
                is_static: storage.is_static,
                section: arr_attrs.section,
                alignment: arr_attrs.alignment,
                is_weak: arr_attrs.is_weak,
                visibility: arr_attrs.visibility,
                is_unused: arr_attrs.is_unused,
                register_name: arr_attrs.register_name,
                home: None,
                cleanup_fn: arr_attrs.cleanup_fn,
                is_thread_local: storage.is_thread_local,
                no_sanitize: arr_attrs.no_sanitize.clone(),
                alias_name: arr_attrs.alias_name.clone(),
                copy_fn: arr_attrs.copy_fn.clone(),
                is_retain: arr_attrs.is_retain,
                is_used_attr: arr_attrs.is_used,
                quals: self.spec_quals.iso_c(),
                addr_space: self.spec_addr_space,
                tls_model: arr_attrs.tls_model.clone(),
                asm_label: arr_attrs.asm_label.clone(),
            })])
        } else {
            // extern 变量可以是 void 类型: 内核使用 `extern const void __nosave_begin, __nosave_end;`
            // 作为链接器 section 标记, 实际类型/大小由链接脚本决定.
            let allow_void = storage.is_extern;
            if matches!(ty, Type::Void) && !allow_void {
                self.err_here(
                    "E0008",
                    "variable declared with void type",
                    Some("variables must have a complete object type; use 'void *' for generic pointers"),
                );
                return None;
            }
            if !name_for_decl.name.is_empty()
                && !self.check_var_redecl(&name_for_decl.name, &ty, sp.clone())
            {
                return None;
            }
            // 变量名后可能有 __attribute__((unused)) 和 __asm__("label") 等
            // GNU 允许两者以任意顺序出现, 如:
            //   type name __asm__("label") __attribute__((visibility("hidden")))
            // 因此用循环解析, 直到既没有 __attribute__ 也没有 __asm__
            let var_attrs = self.parse_attributes();
            let mut attrs = Self::merge_attrs(pre_attrs, var_attrs);
            loop {
                let mut progressed = false;
                // __asm__("label"): 可能是 asm 标签或 register asm("rN")
                if let Some(asm_label) = self.skip_asm_label() {
                    if storage.is_register && attrs.register_name.is_none() {
                        attrs.register_name = Some(asm_label);
                    } else {
                        // GNU asm 标签, 覆盖 ELF 符号名
                        attrs.asm_label = Some(asm_label);
                    }
                    progressed = true;
                }
                // __asm__ 后的 __attribute__: 如 var __asm__("label") __attribute__((...))
                if self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
                    attrs = Self::merge_attrs(attrs, self.parse_attributes());
                    progressed = true;
                }
                if !progressed {
                    break;
                }
            }
            if matches!(self.cur.kind, TokKind::Assign | TokKind::LBrace) {
                // C23 允许省略 '=' 的大括号初始化: int x {5}
                // '{' 由 parse_expr 的 InitList 分支处理 (标量也可用花括号初始化)
                if self.cur.kind == TokKind::Assign {
                    self.advance();
                }
                // 初始化器可引用当前声明符（sizeof(*v)、typeof(v) 等）
                let mut decl_q: Option<QualifierFlags> = None;
                let saved_var_quals = self.spec_quals | self.decl_quals;
                if !name_for_decl.name.is_empty() {
                    self.locals.insert(name_for_decl.name.clone(), ty.clone());
                    // For pointer types, spec_quals applies to pointee, not the pointer.
                    // Use decl_quals (from after *) for pointer types.
                    let var_q = if matches!(ty, Type::Ptr(_)) {
                        self.decl_quals
                    } else {
                        self.spec_quals | self.decl_quals
                    };
                    self.register_var_qual(&name_for_decl.name, var_q);
                    decl_q = Some(var_q);
                }
                let init = self.parse_expr_bp(2)?;
                // const 局部的常量初值登记（_Static_assert 用），口径见前一个声明点。
                if let Some(q) = decl_q {
                    self.register_const_value(&name_for_decl.name, q, &init);
                }
                // C23 constexpr 变量: 初始化器必须是编译期常量
                if attrs.is_constexpr {
                    match const_eval::eval_full(&init, self.opts.fenv_access) {
                        Ok(_) => {}, // 常量表达式, OK
                        Err(_) => {
                            self.err_here(
                                "E0011",
                                "constexpr variable requires constant initializer",
                                Some("C23 constexpr variables must be initialized with a constant expression"),
                            );
                        },
                    }
                }
                let decl_ty = if auto_owned { init.ty() } else { ty.clone() };
                // 允许多声明符: T *a = 0, *b = 0;
                if self.cur.kind != TokKind::Comma && !self.expect(TokKind::Semi, "';'") {
                    return None;
                }
                self.locals
                    .insert(name_for_decl.name.clone(), decl_ty.clone());
                if !self.in_function {
                    self.globals
                        .insert(name_for_decl.name.clone(), decl_ty.clone());
                }
                let pragma_weak = self.is_weak_symbol(&name_for_decl.name);
                Some(vec![Decl::Var(VarDecl {
                    ty: decl_ty,
                    name: name_for_decl,
                    init: Some(init),
                    span: sp,
                    is_extern: storage.is_extern,
                    is_static: storage.is_static,
                    section: attrs.section,
                    alignment: attrs.alignment,
                    is_weak: attrs.is_weak || pragma_weak,
                    visibility: attrs.visibility,
                    is_unused: attrs.is_unused,
                    register_name: attrs.register_name,
                    home: None,
                    cleanup_fn: attrs.cleanup_fn,
                    is_thread_local: storage.is_thread_local,
                    no_sanitize: attrs.no_sanitize.clone(),
                    alias_name: attrs.alias_name.clone(),
                    copy_fn: attrs.copy_fn.clone(),
                    is_retain: attrs.is_retain,
                    is_used_attr: attrs.is_used,
                    quals: saved_var_quals.iso_c(),
                    addr_space: self.spec_addr_space,
                    tls_model: attrs.tls_model.clone(),
                    asm_label: attrs.asm_label.clone(),
                })])
            } else if self.cur.kind == TokKind::Semi {
                // 函数类型的无初值声明符（`typedef int ft(int); ft f1;`）按 C 是
                // **函数声明**（隐式 extern），不是 tentative definition：既不分配
                // 存储，也不该发成有定义的符号。写在这里而不是每个后端站点各判一次：
                // `is_extern` 就是「声明而非定义」的单一表达（codegen 的存储收集与
                // SHN_UNDEF 引用登记都读它）。实测内核 `include/linux/fs_parser.h` 的
                // `fs_param_type fs_param_is_bool, …;` 被当成定义时，每个包含该头的 TU
                // 都在 .bss 里发一份 GLOBAL，`ld -r vmlinux.o` 报 multiple definition。
                let func_decl_extern = matches!(ty, Type::Func(..));
                self.locals.insert(name_for_decl.name.clone(), ty.clone());
                let var_q = if matches!(ty, Type::Ptr(_)) {
                    self.decl_quals
                } else {
                    self.spec_quals | self.decl_quals
                };
                self.register_var_qual(&name_for_decl.name, var_q);
                if !self.in_function {
                    self.globals.insert(name_for_decl.name.clone(), ty.clone());
                }
                self.advance();
                let pragma_weak = self.is_weak_symbol(&name_for_decl.name);
                Some(vec![Decl::Var(VarDecl {
                    ty,
                    name: name_for_decl,
                    init: None,
                    span: sp,
                    is_extern: storage.is_extern || func_decl_extern,
                    is_static: storage.is_static,
                    section: attrs.section,
                    alignment: attrs.alignment,
                    is_weak: attrs.is_weak || pragma_weak,
                    visibility: attrs.visibility,
                    is_unused: attrs.is_unused,
                    register_name: attrs.register_name,
                    home: None,
                    cleanup_fn: attrs.cleanup_fn,
                    is_thread_local: storage.is_thread_local,
                    no_sanitize: attrs.no_sanitize.clone(),
                    alias_name: attrs.alias_name.clone(),
                    copy_fn: attrs.copy_fn.clone(),
                    is_retain: attrs.is_retain,
                    is_used_attr: attrs.is_used,
                    quals: self.spec_quals.iso_c(),
                    addr_space: self.spec_addr_space,
                    tls_model: attrs.tls_model.clone(),
                    asm_label: attrs.asm_label.clone(),
                })])
            } else if self.cur.kind == TokKind::Comma {
                // 同上：多声明符列表（`ft f1, f2;`）里每一个无初值的函数类型名字都是声明。
                let func_decl_extern = matches!(ty, Type::Func(..));
                self.locals.insert(name_for_decl.name.clone(), ty.clone());
                let var_q = if matches!(ty, Type::Ptr(_)) {
                    self.decl_quals
                } else {
                    self.spec_quals | self.decl_quals
                };
                self.register_var_qual(&name_for_decl.name, var_q);
                if !self.in_function {
                    self.globals.insert(name_for_decl.name.clone(), ty.clone());
                }
                let pragma_weak = self.is_weak_symbol(&name_for_decl.name);
                Some(vec![Decl::Var(VarDecl {
                    ty,
                    name: name_for_decl,
                    init: None,
                    span: sp,
                    is_extern: storage.is_extern || func_decl_extern,
                    is_static: storage.is_static,
                    section: attrs.section,
                    alignment: attrs.alignment,
                    is_weak: attrs.is_weak || pragma_weak,
                    visibility: attrs.visibility,
                    is_unused: attrs.is_unused,
                    register_name: attrs.register_name,
                    home: None,
                    cleanup_fn: attrs.cleanup_fn,
                    is_thread_local: storage.is_thread_local,
                    no_sanitize: attrs.no_sanitize.clone(),
                    alias_name: attrs.alias_name.clone(),
                    copy_fn: attrs.copy_fn.clone(),
                    is_retain: attrs.is_retain,
                    is_used_attr: attrs.is_used,
                    quals: self.spec_quals.iso_c(),
                    addr_space: self.spec_addr_space,
                    tls_model: attrs.tls_model.clone(),
                    asm_label: attrs.asm_label.clone(),
                })])
            } else {
                self.err_here(
                    "E0002",
                    format!("expected ';', '=', '(', got {:?}", self.cur.kind),
                    Some("declaration must end with ';' or have an initializer"),
                );
                None
            }
        }
    }

    /// 迭代处理 (* 链: 从内到外构建函数指针类型.
    /// 替代递归实现,避免深层嵌套导致栈溢出.
    /// star_stack: 收集到的每层 (* 的 (ty, attrs), 栈底是最外层, 栈顶是最内层
    fn process_star_chain_iterative(
        &mut self,
        ty: Type,
        mut attrs: ParsedAttrs,
        storage: StorageClass,
        mut star_stack: Vec<(Type, ParsedAttrs)>,
    ) -> Option<Vec<Decl>> {
        // 先检查是否有额外 * 层: (**name), (***name) 等
        let mut extra_stars = 0;
        while self.cur.kind == TokKind::Star {
            self.advance();
            extra_stars += 1;
            self.skip_ptr_qualifiers();
        }
        // 括号包名字
        let name = if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Ident {
            self.advance(); // (
            let id = self.parse_ident()?;
            if !self.expect(TokKind::RParen, "')'") {
                return None;
            }
            id
        } else {
            self.parse_ident()?
        };

        // 构造初始类型 (考虑 extra_stars)
        let mut current_ty = ty.clone();
        for _ in 0..extra_stars {
            current_ty = Type::Ptr(Box::new(current_ty.into()));
        }

        // 名字后必须是 ) (关闭最内层 (*name))
        if self.cur.kind != TokKind::RParen {
            self.err_here(
                "E0002",
                "expected ')' after identifier in function pointer declaration",
                Some("check the declaration syntax"),
            );
            for _ in 0..(1 + star_stack.len()).min(self.parse_depth as usize) {
                self.leave_recursion();
            }
            return None;
        }

        // 关闭最内层的 (*name)
        self.advance(); // 关闭 (*name)

        // 收集数组后缀
        let mut array_sizes = Vec::new();
        while self.cur.kind == TokKind::LBracket {
            self.advance();
            let sz = if self.cur.kind != TokKind::RBracket {
                let e = self.parse_expr()?;
                if let Ok(v) = crate::const_eval::eval(&e) {
                    ArraySize::Const(v.max(0) as usize)
                } else {
                    match &e {
                        Expr::Int { v, .. } => ArraySize::Const(*v as usize),
                        _ => ArraySize::Var(Box::new(e)),
                    }
                }
            } else {
                ArraySize::Const(0)
            };
            self.expect(TokKind::RBracket, "']'");
            array_sizes.push(sz);
        }

        // 构造类型: 数组后缀属于被指向类型
        if !array_sizes.is_empty() {
            let mut base = current_ty.clone();
            for sz in array_sizes.into_iter().rev() {
                base = Type::Array(Box::new(base.into()), sz);
            }
            current_ty = Type::Ptr(Box::new(base.into()));
        }

        // 逐层处理 (* 栈: 从内到外
        // 每层 (* 对应: 可选函数参数 → 关闭 ) → 包裹 Ptr
        // star_stack 是从外到内的顺序 (栈底是外层, 栈顶是最内层)
        // 我们从栈顶 (最内层) 开始处理, 逐层向外
        let mut final_ty = current_ty.clone();
        let layer_count = star_stack.len();

        for i in 0..layer_count {
            // 检查是否有函数参数 (当前 token 是 ( 且后跟类型)
            // 对于 (*(*x)(void))(float), 内层 (*x) 后有 (void), 外层有 (float)
            // 函数参数出现在该层的 ) 关闭之前
            if self.cur.kind == TokKind::LParen {
                self.advance();
                let params = self.parse_params()?;
                if !self.expect(TokKind::RParen, "')'") {
                    for _ in 0..(1 + layer_count).min(self.parse_depth as usize) {
                        self.leave_recursion();
                    }
                    return None;
                }
                // 包裹函数类型
                let func_ty = Type::Func(
                    Box::new(final_ty.into()),
                    params.iter().map(|p| p.ty.clone().into()).collect(),
                );
                final_ty = Type::Ptr(Box::new(func_ty.into()));
            }
            // 若还有外层, 关闭该层的 )
            // 对于 (*(*x)(void))(float), 内层 (void) 后是 ) 关闭外层 (*
            // 对于简单指针链 (*(*(*p))), 每层后直接是 )
            if i + 1 < layer_count && self.cur.kind == TokKind::RParen {
                self.advance();
            }
            // 包裹指针层
            final_ty = Type::Ptr(Box::new(final_ty.into()));
            // 合并该层的属性
            if let Some((_, layer_attrs)) = star_stack.pop() {
                attrs = Self::merge_attrs(attrs, layer_attrs);
            }
        }

        // 额外关闭最外层 (* 的 )
        // parse_var_or_func 已吃掉最外层的 `(*`, 但其对应的 `)` 仍在 token 流中.
        // 对于 int (*(*(*p))) = 0;, star_stack 只有 2 层 (最外层由
        // parse_var_or_func 消费), 但有 3 个 `)`. 需要额外关闭一个.
        if self.cur.kind == TokKind::RParen {
            self.advance();
        }
        // 最外层也需要包裹 Ptr
        final_ty = Type::Ptr(Box::new(final_ty.into()));

        // 外层函数参数: 如 (*(*x)(void))(float) 中的 (float)
        // 在最外层 (* 关闭后, 可能还有函数参数列表
        if self.cur.kind == TokKind::LParen {
            self.advance();
            let outer_params = self.parse_params()?;
            if !self.expect(TokKind::RParen, "')'") {
                return None;
            }
            let func_ty = Type::Func(
                Box::new(final_ty.into()),
                outer_params.iter().map(|p| p.ty.clone().into()).collect(),
            );
            final_ty = Type::Ptr(Box::new(func_ty.into()));
        }

        // 注册变量
        self.locals.insert(name.name.clone(), final_ty.clone());
        if !self.in_function {
            self.globals.insert(name.name.clone(), final_ty.clone());
        }
        attrs.merge(self.parse_attributes());
        self.skip_asm_label();
        let init = if self.cur.kind == TokKind::Assign {
            self.advance();
            Some(self.parse_expr_bp(2)?)
        } else {
            None
        };
        if self.cur.kind != TokKind::Comma && !self.expect(TokKind::Semi, "';'") {
            return None;
        }
        let sp = name.span.clone();
        Some(vec![Decl::Var(VarDecl {
            ty: final_ty,
            name,
            init,
            span: sp,
            is_extern: storage.is_extern,
            is_static: storage.is_static,
            section: attrs.section,
            alignment: attrs.alignment,
            is_weak: attrs.is_weak,
            visibility: attrs.visibility,
            is_unused: attrs.is_unused,
            register_name: attrs.register_name,
            home: None,
            cleanup_fn: attrs.cleanup_fn,
            is_thread_local: storage.is_thread_local,
            no_sanitize: attrs.no_sanitize.clone(),
            alias_name: attrs.alias_name.clone(),
            copy_fn: attrs.copy_fn.clone(),
            is_retain: attrs.is_retain,
            is_used_attr: attrs.is_used,
            quals: self.spec_quals.iso_c(),
            addr_space: self.spec_addr_space,
            tls_model: attrs.tls_model.clone(),
            asm_label: attrs.asm_label.clone(),
        })])
    }

    /// 解析函数指针内层： caller 已吃掉 `(*`、当前 token 为名字
    /// 类型构造与 parse_var_or_func 原始函数指针分支一致。
    fn parse_func_ptr_inner(
        &mut self,
        ty: Type,
        leading_attrs: ParsedAttrs,
        storage: StorageClass,
    ) -> Option<Vec<Decl>> {
        self.parse_func_ptr_inner_inner(ty, leading_attrs, storage, false)
    }

    fn parse_func_ptr_inner_inner(
        &mut self,
        ty: Type,
        leading_attrs: ParsedAttrs,
        storage: StorageClass,
        is_nested: bool,
    ) -> Option<Vec<Decl>> {
        // 检查递归深度,防止深层嵌套 (如 limits-declparen.c 的 10000 层括号) 导致栈溢出
        // 临时禁用深度检查以调试
        // if self.enter_recursion().is_err() {
        //     self.err_here(
        //         "E0001",
        //         "maximum recursion depth exceeded (declaration too nested)",
        //         Some("simplify the declaration or reduce parentheses nesting"),
        //     );
        //     return None;
        // }
        // 可选的 const/volatile/restrict 限定符与段寄存器地址空间限定符
        // (如 __seg_gs): 与 parse_ptr_suffix 中 * 与标识符之间的处理一致,
        // 用 skip_ptr_qualifiers 统一跳过, 避免 E0001.
        self.skip_ptr_qualifiers();
        // 处理 * 和名字之间的属性: 如 void (*__attribute__((...)) fp)();
        let mut attrs = Self::merge_attrs(leading_attrs, self.parse_attributes());

        // 迭代处理嵌套 (* 链,避免深层递归导致栈溢出.
        // limits-declparen.c 有 10000 层 (* 嵌套,递归会栈溢出.
        // 使用显式栈模拟递归: 每层 (* 保存当前状态, 向内层推进;
        // 到达名字后从栈弹出, 从内到外构建类型.
        // 栈元素: (ty, attrs) 元组, 表示该层 (* 的类型和属性
        let mut star_stack: Vec<(Type, ParsedAttrs)> = Vec::new();
        while self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Star {
            // 检查下一个 token 是否是 Ident: 若是, 这是最内层 (*name) 的开始,
            // 停止继续收集栈, 把它交给下方 process_star_chain_iterative 或
            // 直接标识符分支处理. 若是 LParen 或 Star, 这是嵌套的 (*(*name)(...)) 形式,
            // 继续压栈.
            // 即: peek (当前是 *) 之后的下一个 token (cur.peek 是 * 之后的下一个 token)
            // 我们已经 advance 到 * 之后, 所以现在 self.cur 就是 * 后面的 token.
            // 等等, 让我重新看:
            // 进 while 前 cur=(, peek=*.
            // 循环体: advance() -> cur=*, peek=*. 第二次 advance() -> cur=*, peek=<next>.
            // skip_ptr_qualifiers 后 cur 还是 * 后的 token.
            // 此时判断: 若 cur 是 Ident, 那这是 (*name) 最内层, 停止压栈.
            // 若 cur 是 LParen && peek=Star, 那这是嵌套的 (*(* 结构, 继续压栈.
            star_stack.push((ty.clone(), attrs.clone()));
            self.advance(); // 内层 (
            self.advance(); // 内层 *
            self.skip_ptr_qualifiers();
            attrs = Self::merge_attrs(attrs, self.parse_attributes());
            // 探测: 现在 cur 是 * 之后的 token. 若它是 Ident 或者不是 LParen-Star,
            // 就停止继续收集外层嵌套 (避免把 (*name)(params) 中的 (*name) 误判为嵌套).
            if self.cur.kind != TokKind::LParen || self.peek.kind != TokKind::Star {
                break;
            }
        }

        // 如果存在 (* 层,需要处理嵌套结构
        if !star_stack.is_empty() {
            return self.process_star_chain_iterative(ty, attrs, storage, star_stack);
        }
        // 嵌套函数指针: 形如 void (*(*fptype)(int))(void)
        // 内层 (* 后跟另一个 (*name)(params) 而不是直接的标识符名字.
        // star_stack 已经在上面的 while 循环里处理了连续的 (*(*(* 情况,
        // 但对于 typedef 路径, parse_var_or_func 只消费了第一层 ( 与 *,
        // 所以当前 token 是内层的 (*name)(params), 需要递归处理.
        if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Star {
            self.advance(); // 内层 (
            self.advance(); // 内层 *
                            // 递归调用 parse_func_ptr_inner_inner 来处理内层 (*name)(params)
                            // 它返回的是 vec![Decl::Var { ty, .. }], 我们需要取其类型.
            let inner_decls =
                self.parse_func_ptr_inner_inner(ty.clone(), attrs.clone(), storage, true)?;
            let inner_ty = inner_decls
                .iter()
                .find_map(|d| match d {
                    Decl::Var(vd) => Some(vd.ty.clone()),
                    _ => None,
                })
                .unwrap_or(ty.clone());
            // 此时 token 位置应该在内层 ) 之后 (内层的 (*name)(params) 已消费完)
            // 跳过内层关闭的 )
            if self.cur.kind == TokKind::RParen {
                self.advance();
            }
            // 外层函数参数列表: 形如 )(void) 中的 (void)
            let final_ty = if self.cur.kind == TokKind::LParen {
                self.advance();
                let params = self.parse_params()?;
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                let func_ty = Type::Func(
                    Box::new(inner_ty.into()),
                    params.iter().map(|p| p.ty.clone().into()).collect(),
                );
                Type::Ptr(Box::new(func_ty.into()))
            } else {
                inner_ty
            };
            // 注册名字: 从内层 Decl 中取出 name
            let sp = inner_decls
                .iter()
                .find_map(|d| match d {
                    Decl::Var(vd) => Some(vd.name.clone()),
                    _ => None,
                })
                .unwrap_or(Ident {
                    name: String::new(),
                    span: Span::point("", 0, 0),
                });
            self.locals.insert(sp.name.clone(), final_ty.clone());
            if !self.in_function {
                self.globals.insert(sp.name.clone(), final_ty.clone());
            }
            attrs.merge(self.parse_attributes());
            self.skip_asm_label();
            let init = if self.cur.kind == TokKind::Assign {
                self.advance();
                Some(self.parse_expr_bp(2)?)
            } else {
                None
            };
            if self.cur.kind != TokKind::Comma && !self.expect(TokKind::Semi, "';'") {
                return None;
            }
            return Some(vec![Decl::Var(VarDecl {
                ty: final_ty,
                name: sp,
                init,
                span: Span::point("", 0, 0),
                is_extern: storage.is_extern,
                is_static: storage.is_static,
                section: attrs.section,
                alignment: attrs.alignment,
                is_weak: attrs.is_weak,
                visibility: attrs.visibility,
                is_unused: attrs.is_unused,
                register_name: attrs.register_name,
                home: None,
                cleanup_fn: attrs.cleanup_fn,
                is_thread_local: storage.is_thread_local,
                no_sanitize: attrs.no_sanitize.clone(),
                alias_name: attrs.alias_name.clone(),
                copy_fn: attrs.copy_fn.clone(),
                is_retain: attrs.is_retain,
                is_used_attr: attrs.is_used,
                quals: self.spec_quals.iso_c(),
                addr_space: self.spec_addr_space,
                tls_model: attrs.tls_model.clone(),
                asm_label: attrs.asm_label.clone(),
            })]);
        }
        // 额外的 * 层: (**name), (***name) 等 — 多级指针函数声明
        // 如 void (**fn5)(int[]): fn5 是指向函数指针的指针
        let mut extra_stars = 0;
        while self.cur.kind == TokKind::Star {
            self.advance();
            extra_stars += 1;
            self.skip_ptr_qualifiers();
        }
        // 括号包名字: (* const (name)(params)) 中的 (name)
        // C 允许声明符中的名字用额外括号包裹；名字还可以带数组后缀
        // `(*(name[N]))[M]`（名字是数组，元素类型由 `*` 与括号外后缀构成）。
        // 内核现场: drivers/media/usb/gspca/spca508.c:1339
        //   static const u16 (*(init_data_tb[]))[2] = { ... };
        // 旧代码在 `(` name 之后直接 expect `)`，遇到 `[` 报 E0001。
        // 名字数组是声明符的最外层 direct-declarator，维度留到 decl_ty
        // 构造完成后统一包上去。
        let mut name_array_dims: Vec<ArraySize> = Vec::new();
        let name = if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Ident {
            self.advance(); // (
            let id = self.parse_ident()?;
            while self.cur.kind == TokKind::LBracket {
                self.advance();
                let sz = if self.cur.kind != TokKind::RBracket {
                    let e = self.parse_expr()?;
                    if let Ok(v) = crate::const_eval::eval(&e) {
                        ArraySize::Const(v.max(0) as usize)
                    } else {
                        match &e {
                            Expr::Int { v, .. } => ArraySize::Const(*v as usize),
                            _ => ArraySize::Var(Box::new(e)),
                        }
                    }
                } else {
                    ArraySize::Const(0)
                };
                let _ = self.expect(TokKind::RBracket, "']'");
                name_array_dims.push(sz);
            }
            if !self.expect(TokKind::RParen, "')'") {
                return None;
            }
            id
        } else {
            self.parse_ident()?
        };
        // (*name)(params): 函数指针变量，名字后直接是 ) 而非 (
        // 例如: void (*(*x)(void))(float) 中的内层 (*x)
        if self.cur.kind == TokKind::RParen {
            self.advance(); // 关闭 (*name)
                            // 收集数组后缀
            let mut array_sizes = Vec::new();
            while self.cur.kind == TokKind::LBracket {
                self.advance();
                let sz = if self.cur.kind != TokKind::RBracket {
                    let e = self.parse_expr()?;
                    if let Ok(v) = crate::const_eval::eval(&e) {
                        ArraySize::Const(v.max(0) as usize)
                    } else {
                        match &e {
                            Expr::Int { v, .. } => ArraySize::Const(*v as usize),
                            _ => ArraySize::Var(Box::new(e)),
                        }
                    }
                } else {
                    ArraySize::Const(0)
                };
                self.expect(TokKind::RBracket, "']'");
                array_sizes.push(sz);
            }
            // 构造类型: 数组后缀属于被指向类型
            // int (*a)[N] → Ptr(Array(int, N))
            // 注意: ty 此时不含 Ptr (* 在括号内已被消费)
            // 需要构造 Ptr(Array(ty, N))
            let mut decl_ty = if !array_sizes.is_empty() {
                let mut base = ty.clone();
                for sz in array_sizes.into_iter().rev() {
                    base = Type::Array(Box::new(base.into()), sz);
                }
                // extra_stars 属于被指向类型层面
                for _ in 0..extra_stars {
                    base = Type::Ptr(Box::new(base.into()));
                }
                // 包裹指针: (*name) 中的 * 表示结果是 Ptr(...)
                Type::Ptr(Box::new(base.into()))
            } else {
                ty.clone()
            };
            // 函数参数列表 (如果后面是 ( 而非 ) 或 ,)
            if self.cur.kind == TokKind::LParen {
                self.advance();
                let params = self.parse_params()?;
                self.expect(TokKind::RParen, "')'");
                let func_ty = Type::Func(
                    Box::new(decl_ty.clone().into()),
                    params.iter().map(|p| p.ty.clone().into()).collect(),
                );
                decl_ty = Type::Ptr(Box::new(func_ty.into()));
            }
            // 额外的 * 层: (**fn5) 中的第二个 * 添加额外的指针层
            for _ in 0..extra_stars {
                decl_ty = Type::Ptr(Box::new(decl_ty.into()));
            }
            // 名字自带的数组后缀: (*(name[N]))[M] 的 `name[N]` 是最外层
            for sz in std::mem::take(&mut name_array_dims).into_iter().rev() {
                decl_ty = Type::Array(Box::new(decl_ty.into()), sz);
            }
            // 注册变量
            self.locals.insert(name.name.clone(), decl_ty.clone());
            if !self.in_function {
                self.globals.insert(name.name.clone(), decl_ty.clone());
            }
            // 嵌套上下文: 不消费 = init 和 ; — 让外层调用者处理
            if is_nested {
                let sp = name.span.clone();
                self.leave_recursion();
                return Some(vec![Decl::Var(VarDecl {
                    ty: decl_ty,
                    name,
                    init: None,
                    span: sp,
                    is_extern: storage.is_extern,
                    is_static: storage.is_static,
                    section: attrs.section,
                    alignment: attrs.alignment,
                    is_weak: attrs.is_weak,
                    visibility: attrs.visibility,
                    is_unused: attrs.is_unused,
                    register_name: attrs.register_name,
                    home: None,
                    cleanup_fn: attrs.cleanup_fn,
                    is_thread_local: storage.is_thread_local,
                    no_sanitize: attrs.no_sanitize.clone(),
                    alias_name: attrs.alias_name.clone(),
                    copy_fn: attrs.copy_fn.clone(),
                    is_retain: attrs.is_retain,
                    is_used_attr: attrs.is_used,
                    quals: self.spec_quals.iso_c(),
                    addr_space: self.spec_addr_space,
                    tls_model: attrs.tls_model.clone(),
                    asm_label: attrs.asm_label.clone(),
                })]);
            }
            attrs.merge(self.parse_attributes());
            self.skip_asm_label();
            let init = if self.cur.kind == TokKind::Assign {
                self.advance();
                Some(self.parse_expr_bp(2)?)
            } else {
                None
            };
            // 经括号声明符构造的数组（`static const u16 (*(tb[]))[2] = {…}`、
            // 以及 `(*name[])[N]` 一类）要按初始化器补齐不完整维度。
            // 不补的话对象尺寸与 sizeof 都是 0（实测 sizeof=0，而 gcc 给 16）；
            // 与 6862 那支的推导保持一致，并同步重新登记符号表。
            decl_ty = crate::ast::deduce_incomplete_array_dim(decl_ty, init.as_ref());
            self.locals.insert(name.name.clone(), decl_ty.clone());
            if !self.in_function {
                self.globals.insert(name.name.clone(), decl_ty.clone());
            }
            if self.cur.kind != TokKind::Comma && !self.expect(TokKind::Semi, "';'") {
                return None;
            }
            let sp = name.span.clone();
            self.leave_recursion();
            return Some(vec![Decl::Var(VarDecl {
                ty: decl_ty,
                name,
                init,
                span: sp,
                is_extern: storage.is_extern,
                is_static: storage.is_static,
                section: attrs.section,
                alignment: attrs.alignment,
                is_weak: attrs.is_weak,
                visibility: attrs.visibility,
                is_unused: attrs.is_unused,
                register_name: attrs.register_name,
                home: None,
                cleanup_fn: attrs.cleanup_fn,
                is_thread_local: storage.is_thread_local,
                no_sanitize: attrs.no_sanitize.clone(),
                alias_name: attrs.alias_name.clone(),
                copy_fn: attrs.copy_fn.clone(),
                is_retain: attrs.is_retain,
                is_used_attr: attrs.is_used,
                quals: self.spec_quals.iso_c(),
                addr_space: self.spec_addr_space,
                tls_model: attrs.tls_model.clone(),
                asm_label: attrs.asm_label.clone(),
            })]);
        }
        // (*name(params)): 返回指针的函数
        // (*name(params1))(params2): 返回函数指针的函数
        // (*name)(params) / (*name[N])(params): 函数指针（数组）
        if self.cur.kind == TokKind::LParen {
            self.advance();
            let inner_params = self.parse_params()?;
            // `f` 自己的形参是否是变参：必须在解析**第二个**参数表之前抓住，
            // 否则 `self.last_variadic` 此时已经是被指向函数（params2）的结论。
            let inner_variadic = self.last_variadic;
            if !self.expect(TokKind::RParen, "')'") {
                return None;
            }
            // 关闭 (*...) 分组
            if !self.expect(TokKind::RParen, "')'") {
                return None;
            }
            // 外层函数参数列表 (params2)
            if self.cur.kind == TokKind::LParen {
                self.advance();
                let outer_params = self.parse_params()?;
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                // `int *(*f(params1)(params2)` 这个形状里：
                //   params1 是 **f 自己的形参**；
                //   params2 属于**被指向的那个函数**，它是返回类型的一部分。
                // 旧代码把两个列表用反了（拿 params2 当 f 的形参、把 params1 塑进
                // 被指向函数），于是 `f` 看起来不收参数：调用点传的参数没人接，
                // 体里读 `init` 只能靠发射期懒注册拿到一个 Int 猜的栈槽。
                // 实测（与 gcc 对拍）：`int *(*f(int init))(void) { val = init; … }`
                // gcc rc=0、dcc rc=1（修前旧二进制也是 rc=1）。
                let pointed_func = Type::Func(
                    Box::new(ty.clone().into()),
                    outer_params.iter().map(|p| p.ty.clone().into()).collect(),
                );
                let ret_ty = Type::Ptr(Box::new(pointed_func.into()));
                // `f` 自己的类型也要登进 globals：只有一层参数表那条分支会做这件事
                // （见下面 `(*name(params))` 那一支），两支不对称的话，函数名被当值用
                // 时（`(void)make_fnptr;`）解析器认不出它是个函数，只能退到
                // `var_offset` 的兜底路径——给一个函数分配**对象**栈槽。
                let self_func_ty = Type::Func(
                    Box::new(ret_ty.clone().into()),
                    inner_params.iter().map(|p| p.ty.clone().into()).collect(),
                );
                if !self.in_function {
                    self.globals.insert(name.name.clone(), self_func_ty);
                }
                attrs.merge(self.parse_attributes());
                self.skip_asm_label();
                self.locals.load_globals(&self.globals);
                self.in_function = true;
                let saved_func = self.current_function.replace(name.name.clone());
                for p in &inner_params {
                    if let Some(nm) = &p.name {
                        self.locals.insert(nm.name.clone(), p.ty.clone());
                    }
                }

                // Store forward declaration alignment if not present
                // (similar to parse_top_stmt at line 3873-3877)
                self.func_alignments
                    .entry(name.name.clone())
                    .or_insert(attrs.alignment.unwrap_or(8).max(1));
                let body = if self.cur.kind == TokKind::LBrace {
                    self.advance();
                    let b = self.parse_block();
                    if !self.expect(TokKind::RBrace, "'}'") {
                        return None;
                    }
                    Some(b)
                } else {
                    if !self.expect(TokKind::Semi, "';' or '{'") {
                        return None;
                    }
                    None
                };
                attrs.merge(self.parse_attributes());
                self.locals.load_globals(&self.globals);
                self.in_function = false;
                self.current_function = saved_func;
                let sp = name.span.clone();
                self.leave_recursion();

                // Pre-compute alignment before moving `name`
                let resolved_alignment = Some(
                    self.func_alignments
                        .get(&name.name)
                        .map(|&forward_align| {
                            let def_align = attrs.alignment.unwrap_or(8).max(1);
                            // Prefer larger alignment
                            forward_align.max(def_align)
                        })
                        .unwrap_or_else(|| attrs.alignment.unwrap_or(8).max(1)),
                );

                return Some(vec![Decl::Func(FuncDecl {
                    ret_ty,
                    name,
                    nonnull_params: Self::resolve_nonnull_params(&inner_params, &attrs),
                    params: inner_params,
                    body,
                    span: sp,
                    is_extern: storage.is_extern,
                    is_static: storage.is_static,
                    section: attrs.section,
                    alignment: resolved_alignment,
                    is_weak: attrs.is_weak,
                    visibility: attrs.visibility,
                    is_unused: attrs.is_unused,
                    is_cold: attrs.is_cold,
                    is_hot: attrs.is_hot,
                    is_noinline: attrs.is_noinline,
                    is_always_inline: attrs.is_always_inline,
                    is_inline: attrs.is_inline,
                    is_variadic: inner_variadic,
                    is_constructor: attrs.is_constructor,
                    is_destructor: attrs.is_destructor,
                    alias_name: attrs.alias_name.clone().or(attrs.copy_fn.clone()),
                    is_nested: false,
                    upvars: vec![],
                    is_old_style: false,
                    format_kind: attrs.format_kind,
                    format_string_idx: attrs.format_string_idx,
                    format_first_arg: attrs.format_first_arg,
                    no_sanitize: attrs.no_sanitize.clone(),
                    target_clones: attrs.target_clones.clone(),
                    returns_nonnull: attrs.returns_nonnull,
                    ctor_priority: attrs.ctor_priority,
                    dtor_priority: attrs.dtor_priority,
                    is_retain: attrs.is_retain,
                    is_used_attr: attrs.is_used,
                    is_flatten: attrs.is_flatten,
                    error_msg: attrs.error_msg.clone(),
                    warning_msg: attrs.warning_msg.clone(),
                    deprecated_msg: attrs.deprecated_msg.clone(),
                    ifunc_resolver: attrs.ifunc_resolver.clone(),
                    asm_output_template: attrs.asm_output_template.clone(),
                    is_global: attrs.is_global,
                    is_device: attrs.is_device,
                    is_host: attrs.is_host,
                    is_naked: attrs.is_naked,
                    is_noreturn: attrs.is_noreturn,
                    is_pure: attrs.is_pure,
                    is_const_attr: attrs.is_const_attr,
                    returns_twice: attrs.returns_twice,
                    no_instrument: attrs.no_instrument,
                    is_malloc: attrs.is_malloc,
                    malloc_dealloc: attrs.malloc_dealloc.clone(),
                    malloc_dealloc_argno: attrs.malloc_dealloc_argno,
                    alloc_size: attrs.alloc_size,
                    assume_aligned: attrs.assume_aligned,
                    warn_unused_result: attrs.warn_unused_result,
                    is_sentinel: attrs.is_sentinel,
                    format_arg_idx: attrs.format_arg_idx,
                    is_nodiscard: attrs.is_nodiscard,
                    asm_label: attrs.asm_label.clone(),
                })]);
            }
            // (*name(params)) — 返回指针的函数，无外层参数表。
            // `(*name(params))[N]` 的返回类型是「指向 T[N] 的指针」：
            //   `static const u16 (*vc5_hdmi_find_yuv_csc_coeffs(...))[4]`
            // （drivers/gpu/drm/vc4/vc4_hdmi.c）。旧实现不看 `[`，直接期待
            // `;`/`{`，报 E0001 并把函数体当成文件作用域代码。
            let ret_base = if self.cur.kind == TokKind::LBracket {
                self.parse_array_suffix(ty.clone())
            } else {
                ty.clone()
            };
            let ptr_ty = Type::Ptr(Box::new(ret_base.into()));
            let func_ty = Type::Func(
                Box::new(ptr_ty.clone().into()),
                inner_params.iter().map(|p| p.ty.clone().into()).collect(),
            );
            attrs.merge(self.parse_attributes());
            self.skip_asm_label();
            if !self.in_function {
                self.globals.insert(name.name.clone(), func_ty.clone());
            }
            // Store forward declaration alignment (similar to other paths)
            self.func_alignments
                .entry(name.name.clone())
                .or_insert(attrs.alignment.unwrap_or(8).max(1));
            let body = if self.cur.kind == TokKind::LBrace {
                self.advance();
                self.locals.load_globals(&self.globals);
                self.in_function = true;
                let saved_func = self.current_function.replace(name.name.clone());
                for p in &inner_params {
                    if let Some(nm) = &p.name {
                        self.locals.insert(nm.name.clone(), p.ty.clone());
                    }
                }
                let b = self.parse_block();
                if !self.expect(TokKind::RBrace, "'}'") {
                    return None;
                }
                self.locals.load_globals(&self.globals);
                self.in_function = false;
                self.current_function = saved_func;
                Some(b)
            } else {
                if !self.expect(TokKind::Semi, "';' or '{'") {
                    return None;
                }
                None
            };
            let sp = name.span.clone();
            self.leave_recursion();

            // Pre-compute alignment before moving `name`
            let resolved_alignment = Some(
                self.func_alignments
                    .get(&name.name)
                    .map(|&forward_align| {
                        let def_align = attrs.alignment.unwrap_or(8).max(1);
                        // Prefer larger alignment
                        forward_align.max(def_align)
                    })
                    .unwrap_or_else(|| attrs.alignment.unwrap_or(8).max(1)),
            );

            return Some(vec![Decl::Func(FuncDecl {
                ret_ty: ptr_ty,
                name,
                nonnull_params: Self::resolve_nonnull_params(&inner_params, &attrs),
                params: inner_params,
                body,
                span: sp,
                is_extern: storage.is_extern,
                is_static: storage.is_static,
                section: attrs.section,
                alignment: resolved_alignment,
                is_weak: attrs.is_weak,
                visibility: attrs.visibility,
                is_unused: attrs.is_unused,
                is_cold: attrs.is_cold,
                is_hot: attrs.is_hot,
                is_noinline: attrs.is_noinline,
                is_always_inline: attrs.is_always_inline,
                is_inline: attrs.is_inline,
                is_variadic: self.last_variadic,
                is_constructor: attrs.is_constructor,
                is_destructor: attrs.is_destructor,
                alias_name: attrs.alias_name.clone().or(attrs.copy_fn.clone()),
                is_nested: false,
                upvars: vec![],
                is_old_style: false,
                format_kind: attrs.format_kind,
                format_string_idx: attrs.format_string_idx,
                format_first_arg: attrs.format_first_arg,
                no_sanitize: attrs.no_sanitize.clone(),
                target_clones: attrs.target_clones.clone(),
                returns_nonnull: attrs.returns_nonnull,
                ctor_priority: attrs.ctor_priority,
                dtor_priority: attrs.dtor_priority,
                is_retain: attrs.is_retain,
                is_used_attr: attrs.is_used,
                is_flatten: attrs.is_flatten,
                error_msg: attrs.error_msg.clone(),
                warning_msg: attrs.warning_msg.clone(),
                deprecated_msg: attrs.deprecated_msg.clone(),
                ifunc_resolver: attrs.ifunc_resolver.clone(),
                asm_output_template: attrs.asm_output_template.clone(),
                is_global: attrs.is_global,
                is_device: attrs.is_device,
                is_host: attrs.is_host,
                is_naked: attrs.is_naked,
                is_noreturn: attrs.is_noreturn,
                is_pure: attrs.is_pure,
                is_const_attr: attrs.is_const_attr,
                returns_twice: attrs.returns_twice,
                no_instrument: attrs.no_instrument,
                is_malloc: attrs.is_malloc,
                malloc_dealloc: attrs.malloc_dealloc.clone(),
                malloc_dealloc_argno: attrs.malloc_dealloc_argno,
                alloc_size: attrs.alloc_size,
                assume_aligned: attrs.assume_aligned,
                warn_unused_result: attrs.warn_unused_result,
                is_sentinel: attrs.is_sentinel,
                format_arg_idx: attrs.format_arg_idx,
                is_nodiscard: attrs.is_nodiscard,
                asm_label: attrs.asm_label.clone(),
            })]);
        }
        // 标准函数指针变量: type (*name)(params) 或 type (*name[N])(params)
        let array_sizes = {
            let mut sizes = Vec::new();
            while self.cur.kind == TokKind::LBracket {
                self.advance();
                let arr_size = if self.cur.kind != TokKind::RBracket {
                    let e = self.parse_expr()?;
                    // 整型常量表达式按标准折叠为编译期常量, 否则保留为 VLA
                    if let Ok(v) = crate::const_eval::eval(&e) {
                        ArraySize::Const(v.max(0) as usize)
                    } else {
                        match &e {
                            Expr::Int { v, .. } => ArraySize::Const(*v as usize),
                            _ => ArraySize::Var(Box::new(e)),
                        }
                    }
                } else {
                    ArraySize::Const(0)
                };
                if !self.expect(TokKind::RBracket, "']'") {
                    return None;
                }
                sizes.push(arr_size);
            }
            sizes
        };
        if !self.expect(TokKind::RParen, "')'") {
            return None;
        }
        // 处理 `(*name)[N]` 形式: 指向数组的指针 (局部变量)
        // 例如: pmd_t (*early_pgts)[512] = ...;
        let outer_array_sizes = {
            let mut sizes = Vec::new();
            while self.cur.kind == TokKind::LBracket {
                self.advance();
                let arr_size = if self.cur.kind != TokKind::RBracket {
                    let e = self.parse_expr()?;
                    if let Ok(v) = crate::const_eval::eval(&e) {
                        ArraySize::Const(v.max(0) as usize)
                    } else {
                        match &e {
                            Expr::Int { v, .. } => ArraySize::Const(*v as usize),
                            _ => ArraySize::Var(Box::new(e)),
                        }
                    }
                } else {
                    ArraySize::Const(0)
                };
                if !self.expect(TokKind::RBracket, "']'") {
                    return None;
                }
                sizes.push(arr_size);
            }
            sizes
        };
        if self.cur.kind == TokKind::LParen {
            self.advance();
            let params = self.parse_params()?;
            if !self.expect(TokKind::RParen, "')'") {
                return None;
            }
            let func_ty = Type::Func(
                Box::new(ty.clone().into()),
                params.iter().map(|p| p.ty.clone().into()).collect(),
            );
            let mut ptr_ty = Type::Ptr(Box::new(func_ty.into()));
            for sz in array_sizes.into_iter().rev() {
                ptr_ty = Type::Array(Box::new(ptr_ty.into()), sz);
            }
            attrs.merge(self.parse_attributes());
            self.skip_asm_label();
            self.locals.insert(name.name.clone(), ptr_ty.clone());
            if !self.in_function {
                self.globals.insert(name.name.clone(), ptr_ty.clone());
            }
            let init = if self.cur.kind == TokKind::Assign {
                self.advance();
                Some(self.parse_expr_bp(2)?)
            } else {
                None
            };
            // 经括号声明符构造的数组（`static int (*ext[])(sqlite3*) = {…}`）同样要按
            // 初始化器补维度。5957 那次登记用的是推导前（Const(0)）的类型，这里推导完
            // 再登记一次，让符号表与 VarDecl 持同一个类型 —— 否则存储尺寸与 sizeof 分叉。
            ptr_ty = crate::ast::deduce_incomplete_array_dim(ptr_ty, init.as_ref());
            self.locals.insert(name.name.clone(), ptr_ty.clone());
            if !self.in_function {
                self.globals.insert(name.name.clone(), ptr_ty.clone());
            }
            // 多声明符支持: int (*b)(), (*c)();
            // 只在不是多声明符（下一个 token 不是逗号）时才消费分号
            if self.cur.kind != TokKind::Comma && !self.expect(TokKind::Semi, "';'") {
                return None;
            }
            let sp = name.span.clone();
            self.leave_recursion();
            return Some(vec![Decl::Var(VarDecl {
                ty: ptr_ty,
                name,
                init,
                span: sp,
                is_extern: storage.is_extern,
                is_static: storage.is_static,
                section: attrs.section,
                alignment: attrs.alignment,
                is_weak: attrs.is_weak,
                visibility: attrs.visibility,
                is_unused: attrs.is_unused,
                register_name: attrs.register_name,
                home: None,
                cleanup_fn: attrs.cleanup_fn,
                is_thread_local: storage.is_thread_local,
                no_sanitize: attrs.no_sanitize.clone(),
                alias_name: attrs.alias_name.clone(),
                copy_fn: attrs.copy_fn.clone(),
                is_retain: attrs.is_retain,
                is_used_attr: attrs.is_used,
                quals: self.spec_quals.iso_c(),
                addr_space: self.spec_addr_space,
                tls_model: attrs.tls_model.clone(),
                asm_label: attrs.asm_label.clone(),
            })]);
        }
        // 不是函数指针, 只是带括号的声明符 (罕见)
        // 处理 `(*name)[N]` 形式: 指向数组的指针
        attrs.merge(self.parse_attributes());
        self.skip_asm_label();
        let mut ptr_ty = if !outer_array_sizes.is_empty() {
            // 先构造内层数组类型: Array(ty, N1, N2, ...)
            let mut inner_ty = ty;
            for sz in outer_array_sizes.into_iter().rev() {
                inner_ty = Type::Array(Box::new(inner_ty.into()), sz);
            }
            // 然后构造指针类型: Ptr(inner_array)
            Type::Ptr(Box::new(inner_ty.into()))
        } else {
            Type::Ptr(Box::new(ty.into()))
        };
        // 括号**内**的维度（`int (*ap[])[2]` 里那个 `[]`）说的是“ap 本身是数组”，必须套
        // 在 Ptr 外面。旧实现把它丢了，ap 被当成一个指针：`sizeof(ap)/sizeof(ap[0])` 得 1
        // 而不是 2，从第 2 个元素起读到的是相邻内存。
        for sz in array_sizes.into_iter().rev() {
            ptr_ty = Type::Array(Box::new(ptr_ty.into()), sz);
        }
        let init = if self.cur.kind == TokKind::Assign {
            self.advance();
            Some(self.parse_expr_bp(2)?)
        } else {
            None
        };
        // 与函数指针分支同理：按初始化器补不完整维度，并把这个类型同步登记到符号表。
        ptr_ty = crate::ast::deduce_incomplete_array_dim(ptr_ty, init.as_ref());
        self.locals.insert(name.name.clone(), ptr_ty.clone());
        if !self.in_function {
            self.globals.insert(name.name.clone(), ptr_ty.clone());
        }
        if !self.expect(TokKind::Semi, "';'") {
            return None;
        }
        let sp = name.span.clone();
        Some(vec![Decl::Var(VarDecl {
            ty: ptr_ty,
            name,
            init,
            span: sp,
            is_extern: storage.is_extern,
            is_static: storage.is_static,
            section: attrs.section,
            alignment: attrs.alignment,
            is_weak: attrs.is_weak,
            visibility: attrs.visibility,
            is_unused: attrs.is_unused,
            register_name: attrs.register_name,
            home: None,
            cleanup_fn: attrs.cleanup_fn,
            is_thread_local: storage.is_thread_local,
            no_sanitize: attrs.no_sanitize.clone(),
            alias_name: attrs.alias_name.clone(),
            copy_fn: attrs.copy_fn.clone(),
            is_retain: attrs.is_retain,
            is_used_attr: attrs.is_used,
            quals: self.spec_quals.iso_c(),
            addr_space: self.spec_addr_space,
            tls_model: attrs.tls_model.clone(),
            asm_label: attrs.asm_label.clone(),
        })])
    }

    /// 判断 peek 是否像声明符起始（指针/标识符），但排除 __attribute__ 等后缀属性。
    fn peek_declarator_start(&self) -> bool {
        match self.peek.kind {
            TokKind::Star => true,
            TokKind::Ident => !matches!(
                self.peek.text.as_str(),
                "__attribute__"
                    | "__asm__"
                    | "__asm"
                    | "asm"
                    | "__volatile__"
                    | "__volatile"
                    | "__const__"
                    | "__const"
            ),
            _ => false,
        }
    }

    /// 基类型（void/_Bool/__int128/_Fract/_Accum 等会 `break` 的那类）之后是否
    /// 紧跟一个**只能属于声明说明符、不可能是声明符**的 token。
    ///
    /// 为什么需要：C11 6.7.2 允许声明说明符任意排列，`static void inline f()`
    /// 合法（gcc-dg torture/stackalign/inline-1.c）；但上面那些臂在设完 base 后
    /// 直接 break，把 `inline` 丢给了声明符解析 → `expected identifier, got
    /// KwInline`。而 `_Bool _Bool;` 里的第二个 `_Bool` 在本解析器里是合法的
    /// 声明符名字（KwBool 也认作标识符），不能因为「后面还有关键字」就继续吞，
    /// 所以只放行确定不是声明符的 token。
    fn post_type_specifier_follows(&self) -> bool {
        matches!(
            self.cur.kind,
            TokKind::KwInline
                | TokKind::KwStatic
                | TokKind::KwExtern
                | TokKind::KwRegister
                | TokKind::KwConst
                | TokKind::KwVolatile
                | TokKind::KwRestrict
                | TokKind::KwAtomic
        ) || (self.cur.kind == TokKind::Ident
            && matches!(
                self.cur.text.as_str(),
                "__attribute__"
                    | "__asm__"
                    | "__asm"
                    | "__extension__"
                    | "_Noreturn"
                    | "_Alignas"
                    | "__thread"
                    | "_Thread_local"
            ))
            || (self.cur.kind == TokKind::Ident && self.cur.text == "alignas" && self.opts.is_c23)
    }

    fn parse_decl_specifiers(&mut self) -> Option<Type> {
        self.parse_type_mode(true)
    }

    fn parse_type(&mut self) -> Option<Type> {
        self.parse_type_mode(false)
    }

    fn finish_type(&mut self, ty: Type, specifiers_only: bool) -> Type {
        let ty = if self.decl_attrs.may_alias {
            ty.mark_may_alias()
        } else {
            ty
        };
        // 应用 parse_type_mode 中通过 parse_attributes 存储的 vector_size,
        // 处理 __attribute__((vector_size(N))) 出现在类型之前的场景
        let ty = if let Some(vsize) = self.decl_attrs.vector_size.take() {
            let elem_size = ty.size().max(1);
            let count = vsize / elem_size;
            Type::Vector(Box::new(ty.into()), count)
        } else {
            ty
        };
        let ty = self.try_parse_vector_attr(ty);
        if specifiers_only {
            return ty;
        }
        // 限定符可在基类型与 * 之间 (C 声明符语法); 也可出现地址空间限定符
        // `T const *p`: const 在 * 之前, 应属于 pointed-to 类型
        // `T * const p`: const 在 * 之后, 应属于指针变量
        // 先保存 decl_quals, 如果没有 * 则恢复
        let saved_decl_quals = self.decl_quals;
        self.skip_ptr_qualifiers();
        let has_ptr = self.cur.kind == TokKind::Star;
        if !has_ptr {
            // 没有 *, 限定符属于变量而非 pointed-to 类型, 恢复
            self.decl_quals = saved_decl_quals;
        } else {
            // 有 *: 限定符属于 pointed-to 类型
            // 将 skip_ptr_qualifiers 收集的限定符应用到内部类型
            // spec_quals 包含基类型前的限定符 (如 const char *)
            // decl_quals 包含基类型后、* 前的限定符 (如 char const *)
            let inner_quals = self.spec_quals | self.decl_quals;
            self.spec_quals = QualifierFlags::NONE;
            self.decl_quals = QualifierFlags::NONE;
            let ty = self.parse_ptr_suffix_with_quals(ty, inner_quals);
            // 抽象函数指针声明符
            let ty = self.try_parse_abstract_func_ptr(ty);
            return self.parse_array_suffix(ty);
        }
        let ty = self.parse_ptr_suffix(ty);
        // 抽象函数指针声明符: `(*)(params)` 形式 (无变量名的函数指针类型)
        // 例如: void (*)(struct pt_regs *) 在 __builtin_types_compatible_p 中
        let ty = self.try_parse_abstract_func_ptr(ty);
        // 数组后缀: `int [N]`, `int []` (C99 柔性数组), `(int)[N]`
        self.parse_array_suffix(ty)
    }

    /// 尝试解析抽象函数指针声明符: `(*)(params)`
    /// 匹配模式: 当前 token 为 `(`, peek 为 `*`, 再后面为 `)` 或限定符后跟 `)`
    /// 仅匹配无名形式 (抽象声明符), 不匹配 `(*name)(params)` 形式
    fn try_parse_abstract_func_ptr(&mut self, mut ty: Type) -> Type {
        if self.cur.kind != TokKind::LParen || self.peek.kind != TokKind::Star {
            return ty;
        }
        // 保存解析器状态, 以便在不是抽象函数指针时恢复
        let saved_cur = self.cur.clone();
        let saved_peek = self.peek.clone();
        let saved_pos = self.lex.pos;
        let saved_line = self.lex.line;
        let saved_col = self.lex.col;

        self.advance(); // (
        self.advance(); // *
                        // 跳过可能的 const/volatile/restrict 限定符与段寄存器限定符
                        // (__seg_fs/__seg_gs 等): 与 parse_ptr_suffix / parse_func_ptr_inner
                        // 同步, 避免抽象函数指针类型 (如 typeof 中的 `int (*)(...)`)
                        // 报告意外 token.
        self.skip_ptr_qualifiers();
        // 跳过可能的地址空间属性 __attribute__((...))
        if self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
            self.skip_attributes();
        }
        // 如果有标识符, 说明是命名声明符如 (*func), 不是抽象函数指针类型
        // 恢复解析器状态并返回
        if self.cur.kind == TokKind::Ident {
            self.cur = saved_cur;
            self.peek = saved_peek;
            self.lex.pos = saved_pos;
            self.lex.line = saved_line;
            self.lex.col = saved_col;
            return ty;
        }
        if self.cur.kind != TokKind::RParen {
            // 不是抽象函数指针, 恢复状态
            self.cur = saved_cur;
            self.peek = saved_peek;
            self.lex.pos = saved_pos;
            self.lex.line = saved_line;
            self.lex.col = saved_col;
            return ty;
        }
        self.advance(); // )
                        // 现在期望 `(params)` 形式的函数参数列表
        if self.cur.kind != TokKind::LParen {
            // 不是函数指针。但如果 `(*)` 后面跟的是数组后缀（`int (*)[4]`），必须
            // **先**把后缀作用于基类型、**再**包指针 —— 与 parse_params / typedef 那两处
            // 同一个结合顺序：`int (*)[4]` 是「指向 4 个 int 的数组的指针」（8 字节），
            // 不是「4 个 int* 的数组」（32 字节）。旧代码在这里只包一层 `Ptr` 就返回，
            // 剩下的 `[4]` 由调用方的 `parse_array_suffix` 套在指针上，实测
            // `sizeof((int(*)[4])0)` 返 32 而 gcc 返 8。在这里消掉后缀之后，调用方
            // `parse_array_suffix` 就看不到 `[` 了，不会重复包裹。
            if self.cur.kind == TokKind::LBracket {
                let arr_ty = self.parse_array_suffix(ty);
                return Type::Ptr(Box::new(arr_ty.into()));
            }
            // 可能只是指针抽象 `(*)`
            ty = Type::Ptr(Box::new(ty.into()));
            return ty;
        }
        self.advance(); // (
        let params = self.parse_params().unwrap_or_default();
        if self.cur.kind == TokKind::RParen {
            self.advance();
        }
        let func_ty =
            Type::Func(Box::new(ty.into()), params.iter().map(|p| p.ty.clone().into()).collect());
        ty = Type::Ptr(Box::new(func_ty.into()));
        // 可能后面还有函数指针后缀
        self.try_parse_abstract_func_ptr(ty)
    }

    /// 解析类型后的数组后缀: `int`, `int [N]`, `int [N][M]`, `int []`.
    /// 出现在 cast / sizeof / 变量声明等多种上下文. 空括号 `[]` 用 ArraySize::Const(0)
    /// 表示柔性数组, 后续 codegen 阶段会处理为指针语义.
    fn parse_array_suffix(&mut self, mut ty: Type) -> Type {
        // 多维数组从内向外结合 (C11 6.7.6.2p4): `int [2][8]` 是
        // "2 个 int[8]", 收集维度后反转包裹, 与函数指针数组一致.
        let mut arr_sizes = Vec::new();
        while self.cur.kind == TokKind::LBracket {
            let la = self.cur.span.clone();
            self.advance();
            let arr_size = if self.cur.kind != TokKind::RBracket {
                // 跳过 const/static/restrict 限定符
                while matches!(
                    self.cur.kind,
                    TokKind::KwConst
                        | TokKind::KwVolatile
                        | TokKind::KwRestrict
                        | TokKind::KwStatic
                ) {
                    self.advance();
                }
                if self.cur.kind == TokKind::RBracket {
                    ArraySize::Const(0)
                } else {
                    let e = self.parse_expr().unwrap_or(Expr::Int {
                        v: 0,
                        span: la.clone(),
                        ty: Type::Int,
                    });
                    if let Ok(v) = crate::const_eval::eval(&e) {
                        ArraySize::Const(v.max(0) as usize)
                    } else {
                        match &e {
                            Expr::Int { v, .. } => ArraySize::Const(*v as usize),
                            _ => ArraySize::Var(Box::new(e)),
                        }
                    }
                }
            } else {
                ArraySize::Const(0)
            };
            let _ = self.expect(TokKind::RBracket, "']'");
            arr_sizes.push(arr_size);
        }
        for sz in arr_sizes.into_iter().rev() {
            ty = Type::Array(Box::new(ty.into()), sz);
        }
        ty
    }

    fn parse_type_mode(&mut self, specifiers_only: bool) -> Option<Type> {
        let mut is_unsigned = false;
        // 源里有没有显式写 `signed` —— 只用来把 plain `char` 与 `signed char` 分开
        // （见 [`Self::resolve_base`] 的理由）。
        let mut is_signed = false;
        let mut is_long = 0u8;
        let mut is_short = false;
        let mut base: Option<Type> = None;
        // unsigned/signed 在第一个 loop 中被跳过时标记,
        // 传递给第二个 loop 处理. 这样 `unsigned const char`
        // 和单独的 `unsigned` 都能正确解析.
        let mut pre_unsigned = false;
        let mut pre_signed = false;
        // 重置当前声明说明符的限定符和地址空间 (每次新的类型解析开始时清空)
        self.spec_quals = QualifierFlags::NONE;
        self.decl_quals = QualifierFlags::NONE;
        self.spec_addr_space = AddrSpace::None;
        // 跳过存储类/const/volatile/_Atomic/__extension__/__attribute__
        loop {
            // C23 [[attributes]]: 在类型限定符之间出现，在 match 之前检查
            if self.cur.kind == TokKind::LBracket && self.peek.kind == TokKind::LBracket {
                self.parse_std_attributes();
                continue;
            }
            // 段寄存器地址空间限定符可出现在声明说明符序列的任意位置
            if self.try_consume_seg_qualifier() {
                continue;
            }
            match self.cur.kind {
                TokKind::KwStatic => {
                    self.decl_storage.is_static = true;
                    self.advance();
                },
                TokKind::KwExtern => {
                    self.decl_storage.is_extern = true;
                    self.advance();
                },
                TokKind::KwRegister => {
                    self.decl_storage.is_register = true;
                    self.advance();
                },
                TokKind::KwConst => {
                    self.spec_quals |= QualifierFlags::CONST;
                    self.advance();
                },
                TokKind::KwVolatile => {
                    self.spec_quals |= QualifierFlags::VOLATILE;
                    self.advance();
                },
                TokKind::KwRestrict => {
                    self.spec_quals |= QualifierFlags::RESTRICT;
                    self.advance();
                },
                TokKind::KwInline => {
                    self.decl_attrs.is_inline = true;
                    self.advance();
                },
                // constexpr: C23 编译期常量声明.
                // 变量: 隐含 const, 必须以常量表达式初始化
                // 函数: 等价 inline + always_inline
                TokKind::Ident if self.cur.text == "constexpr" => {
                    self.decl_attrs.is_always_inline = true;
                    self.decl_attrs.is_constexpr = true;
                    self.spec_quals |= QualifierFlags::CONST;
                    self.advance();
                },
                // auto: C89 存储类 或 C23 类型推导
                TokKind::KwAuto => {
                    // 检查下一个 token 是否是类型说明符
                    // 如果是, auto 是 C89 存储类 (等价于跳过)
                    // 否则是 C23 类型推导 (auto x = expr;)
                    let next_is_type = matches!(
                        self.peek.kind,
                        TokKind::KwChar
                            | TokKind::KwInt
                            | TokKind::KwShort
                            | TokKind::KwLong
                            | TokKind::KwFloat
                            | TokKind::KwDouble
                            | TokKind::KwSigned
                            | TokKind::KwUnsigned
                            | TokKind::KwVoid
                            | TokKind::KwBool
                            | TokKind::KwStruct
                            | TokKind::KwUnion
                            | TokKind::KwEnum
                            | TokKind::KwConst
                            | TokKind::KwVolatile
                            | TokKind::KwStatic
                            | TokKind::KwExtern
                            | TokKind::KwRegister
                            | TokKind::KwComplex
                            | TokKind::KwAtomic
                            | TokKind::KwAuto
                            | TokKind::KwInline
                    );
                    if next_is_type {
                        // C89 存储类: 跳过 (auto 是默认存储类)
                        self.advance();
                    } else {
                        // C23 类型推导
                        self.advance();
                        self.decl_auto_type = true;
                        return Some(self.finish_type(Type::Int, specifiers_only));
                    }
                },
                // C23 bool 关键字; 非 C23 模式下也识别为 bool,
                // 因为 C++  lowered 输出和 glibc 头文件中广泛使用.
                TokKind::Ident if self.cur.text == "bool" => {
                    base = Some(Type::Bool);
                    self.advance();
                },
                // C23 thread_local (仅 C23 模式; C11 拼写为 _Thread_local)
                TokKind::Ident if self.cur.text == "thread_local" && self.opts.is_c23 => {
                    self.decl_storage.is_thread_local = true;
                    self.advance();
                },
                // C23 alignas(N) / alignas(type); _Alignas 为 C11 拼写 (无条件)
                TokKind::Ident
                    if (self.cur.text == "alignas" && self.opts.is_c23)
                        || self.cur.text == "_Alignas" =>
                {
                    self.advance();
                    if self.cur.kind == TokKind::LParen {
                        self.advance();
                        if self.is_type_start() && self.cur.kind != TokKind::Number {
                            // alignas(type): 取该类型的对齐值
                            if let Some(t) = self.parse_type() {
                                let a = t.align();
                                let cur = self.decl_attrs.alignment.unwrap_or(0);
                                self.decl_attrs.alignment = Some(cur.max(a));
                            }
                        } else {
                            // alignas(常量表达式): 编译期求值
                            if let Some(e) = self.parse_expr_bp(2) {
                                if let Ok(v) = crate::const_eval::eval(&e) {
                                    if v > 0 {
                                        let cur = self.decl_attrs.alignment.unwrap_or(0);
                                        self.decl_attrs.alignment = Some(cur.max(v as usize));
                                    }
                                }
                            }
                        }
                        if self.cur.kind == TokKind::RParen {
                            self.advance();
                        }
                    }
                },
                // _Noreturn: C11 函数限定符, 标记函数不返回
                // codegen 在函数末尾插入 trap 指令 (ud2 / brk)
                // 防止执行流落入后续代码
                TokKind::Ident if self.cur.text == "_Noreturn" => {
                    self.decl_attrs.is_noreturn = true;
                    self.advance();
                },
                // _Thread_local / __thread：线程局部存储
                TokKind::Ident
                    if self.cur.text == "_Thread_local" || self.cur.text == "__thread" =>
                {
                    self.decl_storage.is_thread_local = true;
                    self.advance();
                },
                TokKind::KwAtomic => {
                    self.advance();
                    // _Atomic(type) 形式: 解析内部类型并包装为 Atomic
                    if self.cur.kind == TokKind::LParen {
                        self.advance();
                        let inner = self.parse_type();
                        if self.cur.kind == TokKind::RParen {
                            self.advance();
                        }
                        let ty = Type::Atomic(Box::new(inner?.into()));
                        return Some(self.finish_type(ty, specifiers_only));
                    }
                    // _Atomic 作为类型限定符: 设置 is_atomic 标志
                    // 注意: 不做类型包装, 让后续解析决定具体的类型上下文
                    // 在 parse_ptr_suffix 中也会处理 _Atomic 限定符
                    // 当前简化: 作为 qualifier 跳过, 不生成 Type::Atomic 包装
                    // (详细的类型包装在 _Atomic(type) 语法中已完成)
                },
                // unsigned/signed: 在第一个 loop 中跳过并标记,
                // 不设 is_unsigned 以避免提前返回.
                // const/volatile 等可在其后出现 (如 `unsigned const char`).
                TokKind::KwUnsigned => {
                    pre_unsigned = true;
                    self.advance();
                },
                TokKind::KwSigned => {
                    pre_signed = true;
                    self.advance();
                },
                // __extension__: GNU 扩展, 抑制警告, 直接跳过
                TokKind::Ident if self.cur.text == "__extension__" => {
                    self.advance();
                },
                // __attribute__: 在类型限定符之间出现, 跳过
                TokKind::Ident if self.cur.text == "__attribute__" => {
                    let attrs = self.parse_attributes();
                    self.decl_attrs.merge(attrs);
                },
                // __asm__("label"): 在类型限定符之间出现, 跳过
                TokKind::Ident if self.cur.text == "__asm__" || self.cur.text == "__asm" => {
                    self.skip_asm_label();
                },
                // __auto_type: GNU 扩展，类型由 = 后表达式推导
                TokKind::Ident if self.cur.text == "__auto_type" => {
                    self.advance();
                    self.decl_auto_type = true;
                    return Some(self.finish_type(Type::Int, specifiers_only));
                },
                // typeof(expr/type): GNU 扩展, 推导类型
                // typeof_unqual: C23 关键字 (仅 C23 模式); dcc 类型系统不保留
                // 限定符, 故与 typeof 等价
                TokKind::Ident
                    if self.cur.text == "typeof"
                        || self.cur.text == "__typeof__"
                        || self.cur.text == "__typeof"
                        || (self.cur.text == "typeof_unqual" && self.opts.is_c23) =>
                {
                    self.advance();
                    if self.cur.kind == TokKind::LParen {
                        self.advance();
                        // typeof 的操作数是**表达式/类型**上下文，里面可以嵌块级声明
                        // （内核 `max()` 的 `__compiletime_assert` 就是 `extern void f(void);`）。
                        // 那类内层声明会把 `decl_storage`/`decl_attrs`/`spec_quals` 置脏，
                        // 而外层 `typeof(...) name;` 随后读的正是这几个字段 ⇒ 变量被误判成
                        // extern 纯声明（`hoist_block_extern` 把名字提到文件作用域当全局引用，
                        // 遍历器也按“不占帧槽”跳过它，发射期再懒注册就撞 E1133）。
                        // 所以操作数前后必须快照/回写声明状态，与 `parse_declaration` 的
                        // 入口复位同一个口径。
                        let saved_storage = self.decl_storage;
                        let saved_attrs = self.decl_attrs.clone();
                        let saved_spec_quals = self.spec_quals;
                        let saved_decl_quals = self.decl_quals;
                        let saved_addr_space = self.spec_addr_space;
                        let saved_auto_type = self.decl_auto_type;
                        let operand = if self.typeof_operand_is_type_form() {
                            self.allow_named_type = true;
                            let ty = self.parse_type()?;
                            self.allow_named_type = false;
                            Some(ty)
                        } else {
                            let e = self.parse_expr()?;
                            // typeof("...") 的口径是**字符数组** char[N]（C11 6.5.2.5
                            // 字符串字面量类型为数组，数组不在此处衰变），而
                            // Expr::String 携带的 ty 是供右值使用的衰减指针。
                            // 内核 include/linux/elfnote.h 的 ELFNOTE 用
                            // `typeof(desc) _desc`，desc 为空串时 gcc 给 char[1]；
                            // dcc 若按 char* 推，_desc 变成 8 字节并带一条
                            // R_X86_64_64 重定位，链接后覆盖相邻 ELF note 的
                            // namesz —— QEMU 因此读不到 Xen PHYS32_ENTRY note
                            // （报 Error loading uncompressed kernel without PVH
                            // ELF Note）。宽/u/U 字面量按元素字节数折算长度。
                            let ty = match &e {
                                Expr::String { data, ty, .. } => match ty {
                                    Type::Ptr(elem) => {
                                        let esz = elem.base.size().max(1);
                                        Type::Array(
                                            elem.clone(),
                                            ArraySize::Const(data.len() / esz),
                                        )
                                    },
                                    _ => ty.clone(),
                                },
                                _ => e.ty(),
                            };
                            Some(ty)
                        };
                        self.decl_storage = saved_storage;
                        self.decl_attrs = saved_attrs;
                        self.spec_quals = saved_spec_quals;
                        self.decl_quals = saved_decl_quals;
                        self.spec_addr_space = saved_addr_space;
                        self.decl_auto_type = saved_auto_type;
                        if self.cur.kind == TokKind::RParen {
                            self.advance();
                        }
                        if let Some(ty) = operand {
                            return Some(self.finish_type(ty, specifiers_only));
                        }
                    }
                },
                // __const__/__volatile__/__restrict__/__restrict: GNU 扩展拼写, 同 const/volatile/restrict
                TokKind::Ident
                    if self.cur.text == "__const__"
                        || self.cur.text == "__const"
                        || self.cur.text == "__volatile__"
                        || self.cur.text == "__volatile"
                        || self.cur.text == "__restrict__"
                        || self.cur.text == "__restrict" =>
                {
                    self.advance();
                },
                // __seg_fs / __seg_gs / __seg_cs / __seg_ds / __seg_es / __seg_ss:
                // x86 段寄存器地址空间限定符 (per-cpu 变量访问需要)。
                // 已由循环顶部的 `try_consume_seg_qualifier` 统一处理（两个分词循环共用
                // 同一个入口），此处不再单独一条 arm。
                // CUDA/HIP 函数限定符: __global__ / __device__ / __host__
                // 仅 -fcuda / -fhip 时解析为限定符 (否则是普通标识符,
                // 由后续语义阶段报 undeclared, 位置精确到标识符)
                TokKind::Ident
                    if matches!(
                        self.cur.text.as_str(),
                        "__global__" | "__device__" | "__host__"
                    ) && (self.opts.cuda || self.opts.hip) =>
                {
                    match self.cur.text.as_str() {
                        "__global__" => self.decl_attrs.is_global = true,
                        "__device__" => self.decl_attrs.is_device = true,
                        _ => self.decl_attrs.is_host = true,
                    }
                    self.advance();
                },
                // MSVC 扩展 _ms_restrict: 视为 restrict 同义
                TokKind::Ident if self.cur.text == "_ms_restrict" => {
                    self.advance();
                },
                // MSVC 扩展 __declspec: 解析参数并转化为等价 GCC 属性
                // 形式: __declspec(align(8)) / __declspec(noreturn) / __declspec(thread)
                //       __declspec(dllimport) / __declspec(dllexport)
                TokKind::Ident if self.cur.text == "__declspec" => {
                    self.advance();
                    if self.cur.kind == TokKind::LParen {
                        self.advance();
                        // 解析 __declspec 的内容, 逐个 ident 应用等价属性
                        while self.cur.kind != TokKind::RParen && self.cur.kind != TokKind::Eof {
                            if self.cur.kind == TokKind::Ident {
                                let kw = self.cur.text.clone();
                                self.advance();
                                if kw == "thread" {
                                    // __declspec(thread) ≡ __thread (TLS 变量)
                                    self.decl_storage.is_thread_local = true;
                                } else if kw == "noreturn" || kw == "_Noreturn" {
                                    // __declspec(noreturn) 标记函数不返回:
                                    // 加 cold + noinline 提示, 同时设 is_noreturn
                                    // 让 codegen 在函数末尾插入 trap 指令
                                    // 同时接受 _Noreturn (预处理器展开 stdnoreturn.h 的 noreturn 宏后)
                                    self.decl_attrs.is_cold = true;
                                    self.decl_attrs.is_noinline = true;
                                    self.decl_attrs.is_noreturn = true;
                                } else if kw == "align" {
                                    // __declspec(align(N)): 设置对齐
                                    if self.cur.kind == TokKind::LParen {
                                        self.advance();
                                        if self.cur.kind == TokKind::Number {
                                            if let Ok(n) = self.cur.text.parse::<usize>() {
                                                // 已有 alignment 则取较大者
                                                let cur = self.decl_attrs.alignment.unwrap_or(0);
                                                self.decl_attrs.alignment = Some(cur.max(n));
                                            }
                                            self.advance();
                                        }
                                        if self.cur.kind == TokKind::RParen {
                                            self.advance();
                                        }
                                    }
                                }
                                // dllimport / dllexport / 其他: 接受但无 codegen 差异
                            } else if self.cur.kind == TokKind::Number {
                                self.advance();
                            } else if self.cur.kind == TokKind::LParen {
                                // 跳过一个带参数的子句 (例如 align(N))
                                self.advance();
                                let mut depth = 1i32;
                                while depth > 0 && self.cur.kind != TokKind::Eof {
                                    if self.cur.kind == TokKind::LParen {
                                        depth += 1;
                                    } else if self.cur.kind == TokKind::RParen {
                                        depth -= 1;
                                    }
                                    if depth > 0 {
                                        self.advance();
                                    }
                                }
                                if self.cur.kind == TokKind::RParen {
                                    self.advance();
                                }
                            } else {
                                self.advance();
                            }
                        }
                        if self.cur.kind == TokKind::RParen {
                            self.advance();
                        }
                    }
                },
                // MSVC 扩展 __pragma: 跳过参数
                TokKind::Ident if self.cur.text == "__pragma" => {
                    self.advance();
                    if self.cur.kind == TokKind::LParen {
                        self.advance();
                        let mut depth = 1i32;
                        while depth > 0 && self.cur.kind != TokKind::Eof {
                            if self.cur.kind == TokKind::LParen {
                                depth += 1;
                            } else if self.cur.kind == TokKind::RParen {
                                depth -= 1;
                            }
                            self.advance();
                        }
                    }
                },
                // _Pragma("..."): C99 操作符
                TokKind::Ident if self.cur.text == "_Pragma" => {
                    self.advance();
                    if self.cur.kind == TokKind::LParen {
                        self.advance();
                        // 提取字符串字面量; 实际应用在 preproc 阶段已经完成
                        // (preproc 把 _Pragma(...) 整体收集到 pending_pragmas 后批量执行).
                        // 此处仅做语法消费, 不再额外处理.
                        if self.cur.kind == TokKind::StringLit {
                            self.advance();
                        }
                        while self.cur.kind != TokKind::RParen && self.cur.kind != TokKind::Eof {
                            self.advance();
                        }
                        if self.cur.kind == TokKind::RParen {
                            self.advance();
                        }
                    }
                },
                // SysV AMD64 va_list: gp_offset, fp_offset,
                // overflow_arg_area, reg_save_area.  C ABI 中它是单元素数组；
                // 定义为数组类型使其在函数传参时自动退化为指针。
                TokKind::Ident if self.cur.text == "__builtin_va_list" => {
                    self.advance();
                    let va_struct = Type::Struct(
                        "__dcc_sysv_va_list".into(),
                        Arc::new(vec![
                            Field {
                                name: "gp_offset".into(),
                                ty: Type::UInt,
                                offset: 0,
                                bit_width: None,
                                bit_offset: 0,
                                quals: QualifierFlags::NONE,
                                ptr_quals: vec![],
                                field_align: None,
                                field_packed: false,
                            },
                            Field {
                                name: "fp_offset".into(),
                                ty: Type::UInt,
                                offset: 4,
                                bit_width: None,
                                bit_offset: 0,
                                quals: QualifierFlags::NONE,
                                ptr_quals: vec![],
                                field_align: None,
                                field_packed: false,
                            },
                            Field {
                                name: "overflow_arg_area".into(),
                                ty: Type::Ptr(Box::new(Type::Void.into())),
                                offset: 8,
                                bit_width: None,
                                bit_offset: 0,
                                quals: QualifierFlags::NONE,
                                ptr_quals: vec![],
                                field_align: None,
                                field_packed: false,
                            },
                            Field {
                                name: "reg_save_area".into(),
                                ty: Type::Ptr(Box::new(Type::Void.into())),
                                offset: 16,
                                bit_width: None,
                                bit_offset: 0,
                                quals: QualifierFlags::NONE,
                                ptr_quals: vec![],
                                field_align: None,
                                field_packed: false,
                            },
                        ]),
                        8, // va_list align: max field = ptr (8)
                        false,
                        false,
                    );
                    // 包装为单元素数组，使其在传参时退化为指针
                    base = Some(Type::Array(Box::new(va_struct.into()), ArraySize::Const(1)));
                },
                // constexpr: C23 编译期常量声明.
                // 变量: 隐含 const, 必须以常量表达式初始化
                // 函数: 等价 inline + always_inline
                TokKind::Ident if self.cur.text == "constexpr" => {
                    self.decl_attrs.is_always_inline = true;
                    self.decl_attrs.is_constexpr = true;
                    self.spec_quals |= QualifierFlags::CONST;
                    self.advance();
                },
                // ISO/IEC TS 18661 / C23 扩展浮点类型 _FloatN / _FloatNx.
                // x86-64 上的格式等价 (glibc <bits/floatn-common.h>):
                //   _Float16 = binary16  → float 退化表示 (sizeof 4, 已知限制)
                //   _Float32 = binary32  → float
                //   _Float32x = binary64 → double
                //   _Float64 = binary64  → double
                //   _Float64x = binary80 → long double (16B)
                //   _Float128 / _Float128x = binary128 → long double (16B)
                TokKind::Ident if matches!(self.cur.text.as_str(), "_Float16" | "_Float32") => {
                    base = Some(Type::Float);
                    self.advance();
                },
                TokKind::Ident if self.cur.text == "_Float32x" => {
                    base = Some(Type::Double);
                    self.advance();
                },
                TokKind::Ident if self.cur.text == "_Float64" => {
                    base = Some(Type::Double);
                    self.advance();
                },
                // `__float80` 在 x86-64 上就是 x87 80-bit 扩展格式，与
                // long double 是同一个类型（size/align 均 16B），映射是准确的。
                // `_Float64x` 同理（x86-64 上即 long double）。
                TokKind::Ident if matches!(self.cur.text.as_str(), "_Float64x" | "__float80") => {
                    base = Some(Type::LongDouble);
                    self.advance();
                },
                // binary128 (IEEE quad)：独立的 `Type::Float128`。
                // 与 long double 的区别不只是位型：值通道是 xmm0 的 16 字节
                // 而非 x87 st(0)，算术/比较/转换全部走 libgcc TFmode 软浮点。
                TokKind::Ident
                    if matches!(
                        self.cur.text.as_str(),
                        "_Float128" | "_Float128x" | "__float128" | "__float128x"
                    ) =>
                {
                    base = Some(Type::Float128);
                    self.advance();
                },
                // _BitInt(N): C23 定宽整数类型
                // 用 base 类型 + 标志位, 让 resolve_base 统一处理 signed/unsigned
                TokKind::Ident if self.cur.text == "_BitInt" => {
                    self.advance();
                    let width = self.parse_bitint_width();
                    // 映射到基础类型, signed/unsigned 由 is_unsigned 标志决定
                    match width {
                        0..=8 => {
                            base = Some(Type::Char);
                        },
                        9..=16 => {
                            is_short = true;
                        },
                        17..=32 => {
                            base = Some(Type::Int);
                        },
                        _ => {
                            is_long = 2;
                        },
                    }
                },
                // 内核属性宏 (__weak, __init 等): 仅在后面是标识符或指针时跳过
                TokKind::Ident
                    if self.cur.text.starts_with("__")
                        && !self.typedefs.contains_key(&self.cur.text)
                        && self.peek_declarator_start() =>
                {
                    self.advance();
                },
                _ => break,
            }
        }
        // 如果已从 _BitInt(typeof 等确定了 base 类型,立即解析避免后续 ident 误判
        // 注意: 必须放在 struct/union/enum/ident 检查之前
        // _Complex 不在此触发早退: 它可与 _Atomic/限定符任意顺序组合,
        // 且必须配 float/double/long double 基类型, 留到第二个 loop 统一处理.
        // pre_unsigned: 第一个 loop 中看到了 unsigned, 若后面不是类型关键字
        // (如 `unsigned x`), 则 unsigned 是完整类型, 立即返回.
        // 若后面是类型关键字 (如 `unsigned const char`), 不返回, 让第二个 loop 处理.
        if pre_unsigned && !self.is_peek_type_start_after_unsigned() {
            is_unsigned = true;
        }
        // pre_signed: 第一个 loop 中看到了 signed, 若后面不是类型关键字
        // (如 `signed x`), 则 signed 等价于 int, 立即返回.
        //
        // `base.is_none()`: 第一个 loop 已经从类型关键字本身确定过基类型时
        // （`signed _BitInt(1)` 的 `_BitInt` 臂把 base 设成 `Char`），signed 并不是
        // “单独出现”，不能把基类型改写成 int。漏了这个判据的实测现场是
        // `torture/bitint-96.c`：形参 `signed _BitInt(1) b[21]` 的元素类型变成
        // 4 字节 int（步长 4、`movsxd` 4 字节装载），而 `_BitInt(1)` / `const
        // _BitInt(1)` 是 1 字节 `Char`，同一个数组的三种拼写走出两种布局，bar()
        // 结果全错。C23 里 `signed _BitInt(N)` 与 `_BitInt(N)` 是同一个类型。
        if pre_signed && base.is_none() && !self.is_peek_type_start_after_unsigned() {
            base = Some(Type::Int); // signed alone = signed int
        }
        if base.is_some() || is_unsigned || is_long > 0 || is_short {
            let ty = self.resolve_base(base, is_unsigned, is_long, is_short, is_signed);
            return Some(self.finish_type(ty, specifiers_only));
        }
        // 隐式 int + 指针声明: `*var;` 等价于 `int *var;`
        // gnu89/gnu11 模式下允许，当前 token 是 * 且尚未解析到基类型
        if base.is_none()
            && self.cur.kind == TokKind::Star
            && specifiers_only
            && (self.opts.allow_implicit_int || self.opts.permissive)
        {
            self.warn_here(
                "W0001",
                "type defaults to 'int' in declaration without a type specifier",
                Some("add an explicit type such as 'int'"),
            );
            return Some(self.finish_type(Type::Int, specifiers_only));
        }
        // struct/union/enum
        if self.cur.kind == TokKind::KwStruct || self.cur.kind == TokKind::KwUnion {
            let is_u = self.cur.kind == TokKind::KwUnion;
            // struct 关键字所在行, 用于查询 #pragma pack
            let struct_line = self.cur.span.line;
            self.advance();
            // struct __attribute__((packed/aligned/may_alias)) name
            let mut pack = false;
            let mut align_n: Option<usize> = None;
            let mut may_alias = self.decl_attrs.may_alias;
            let mut sso_order: Option<String> = None;
            while self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
                let pre_attrs = self.parse_attributes();
                if pre_attrs.is_packed {
                    pack = true;
                }
                if pre_attrs.alignment.is_some() {
                    align_n = pre_attrs.alignment;
                }
                if pre_attrs.may_alias {
                    may_alias = true;
                }
                if pre_attrs.scalar_storage_order.is_some() {
                    sso_order = pre_attrs.scalar_storage_order.clone();
                }
                self.decl_attrs.merge(pre_attrs);
            }
            let nm = if self.cur.kind == TokKind::Ident {
                let n = self.cur.text.clone();
                self.advance();
                n
            } else {
                String::new()
            };
            // If the "name" is __attribute__, it's a post-body type attribute,
            // not a variable name.  Parse it to extract packed/aligned, then
            // continue looking for the struct body '{'.
            // e.g.: struct page { ... } __attribute__((__aligned__(N)));
            // Here the attribute is actually after '}', but since there is no
            // explicit struct name token, the parser encounters __attribute__
            // in the name position.
            let nm = if nm == "__attribute__" {
                // Parse post-body __attribute__((...)) blocks
                let post_attrs = self.parse_attributes();
                if post_attrs.is_packed {
                    pack = true;
                }
                if post_attrs.alignment.is_some() {
                    align_n = post_attrs.alignment;
                }
                if post_attrs.may_alias {
                    may_alias = true;
                }
                if post_attrs.scalar_storage_order.is_some() {
                    sso_order = post_attrs.scalar_storage_order.clone();
                }
                self.decl_attrs.merge(post_attrs);
                // After attributes, check for actual struct name
                if self.cur.kind == TokKind::Ident && self.cur.text != "__attribute__" {
                    let n = self.cur.text.clone();
                    self.advance();
                    n
                } else {
                    String::new()
                }
            } else {
                nm
            };
            if self.cur.kind == TokKind::LBrace {
                self.advance();
                let fields = self.parse_fields();
                if !self.expect(TokKind::RBrace, "'}'") {
                    return None;
                }
                let mut fields = fields;
                // C99 6.7.2.1: flexible array member (FAM) 必须是结构体末尾成员,
                // 且结构体必须含 ≥ 1 个具名字段. union 内不允许 FAM.
                // GCC 扩展允许所有这些模式, Linux 内核大量使用:
                //   - FAM 在 struct 中间: __cacheline_group, stack guards, LSM hooks
                //   - 仅含 FAM 的 struct: UAPI 头文件
                //   - union 中零长数组: 某些宏展开
                // GCC 默认不警告这些模式, dcc 也不应警告.
                if !is_u {
                    let last_idx = fields.len().saturating_sub(1);
                    for (idx, f) in fields.iter().enumerate() {
                        if is_zero_sized_array(&f.ty) {
                            if idx != last_idx {
                                // GCC 扩展: FAM 出现在 struct 中间, 静默接受
                            } else if count_named_fields(&fields) < 2 {
                                // GCC 扩展: 仅含 FAM 的 struct, 静默接受
                            }
                        }
                    }
                }
                // union 中零长数组：GCC 扩展，静默接受
                // 检查 struct 后的 __attribute__((packed/aligned(N)/may_alias/...))
                if self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
                    let post_attrs = self.parse_attributes();
                    if post_attrs.is_packed {
                        pack = true;
                    }
                    if post_attrs.alignment.is_some() {
                        align_n = post_attrs.alignment;
                    }
                    if post_attrs.may_alias {
                        may_alias = true;
                    }
                    if post_attrs.scalar_storage_order.is_some() {
                        sso_order = post_attrs.scalar_storage_order.clone();
                    }
                    // 非类型属性存入 decl_attrs 供后续声明使用
                    self.decl_attrs.merge(post_attrs);
                }
                if pack {
                    Type::layout_struct_packed(&mut fields, is_u);
                    // Packed union: 添加零宽度哨兵字段, 使 aggregate_align_from_offsets
                    // 能检测到该 union 是 packed 的 (对齐为 1 而非自然对齐).
                    // 哨兵 bit_width=Some(0) 不影响 size() 计算 (union size = max field size).
                    if is_u {
                        fields.push(Field {
                            name: "\0__packed__".into(),
                            ty: Type::UChar,
                            offset: 0,
                            bit_width: Some(0),
                            bit_offset: 0,
                            quals: QualifierFlags::NONE,
                            ptr_quals: vec![],
                            field_align: None,
                            field_packed: false,
                        });
                    }
                } else {
                    // 优先级: __attribute__((packed)) > 当前 #pragma pack(n) > 自然对齐
                    let max_align = self.pack_at_line(struct_line);
                    if std::env::var_os("DCC_DEBUG_PACK").is_some() {
                        eprintln!("[pack] struct {} line {} -> {:?}", nm, struct_line, max_align);
                    }
                    Type::layout_struct_with_pack(&mut fields, is_u, max_align);
                }
                // __attribute__((aligned(n))) only raises the struct's
                // overall alignment requirement; it does NOT realign each
                // field. The size() method already rounds up the final size
                // to the struct alignment.
                // 计算并存储结构体对齐值
                let struct_align = if pack {
                    1
                } else {
                    let pragma_pack = self.pack_at_line(struct_line);
                    // 考虑字段级 aligned 属性: max(field_align 或 natural alignment)
                    let max_field = fields
                        .iter()
                        .map(|f| match f.field_align {
                            Some(a) => a,
                            None => f.ty.align(),
                        })
                        .max()
                        .unwrap_or(1)
                        .max(1);
                    match pragma_pack {
                        Some(n) if n < max_field => n,
                        _ => max_field,
                    }
                };
                // __attribute__((aligned(n))) 可提升对齐
                let struct_align = if let Some(a) = align_n {
                    struct_align.max(a)
                } else {
                    struct_align
                };
                // 完成定义时合并前向声明上已经保存的 may_alias。
                let may_alias = may_alias
                    || (!nm.is_empty()
                        && self.struct_defs.get(&nm).is_some_and(|defined| defined.4));
                // 记录 may_alias 类型属性供后续使用
                if may_alias {
                    self.decl_attrs.may_alias = true;
                }
                // struct_level scalar_storage_order: 决定是否反转所有标量的字节序
                let host_be = cfg!(target_endian = "big");
                let reverse_sso = match sso_order.as_deref() {
                    Some("big-endian") => !host_be,
                    Some("little-endian") => host_be,
                    _ => false,
                };
                // SSO 大端: 位域在存储单元内**从最高位向下**分配, 而
                // `layout_struct*` 按小端（自低位向高位）算出 bit_offset。
                // 二者差一次容器内的镜像:
                //     bit_offset_be = unit_bits - bit_offset_le - width
                // 运行期读写容器时再按大端解释（bswap）, 与 GCC 一致。
                // 实测对齐 (gcc 14, sso4.c): `unsigned a:3; unsigned b:5;
                // unsigned c:24;` 的 a 在 byte0 bit5..7、b 在 byte0 bit0..4、
                // c 在 byte1..3 大端。
                if reverse_sso {
                    // 同一存储单元的字段共享容器宽度（混装时取最大声明类型:
                    // `uint64_t x:47; unsigned y:15` 的 y 在 8 字节单元内）。
                    let mut unit_bits_of = std::collections::HashMap::new();
                    for f in fields.iter() {
                        if f.bit_width.is_some() {
                            let b = (f.ty.size() * 8) as u32;
                            let e = unit_bits_of.entry(f.offset).or_insert(b);
                            *e = (*e).max(b);
                        }
                    }
                    for f in fields.iter_mut() {
                        if let Some(bw) = f.bit_width {
                            if bw > 0 {
                                let unit_bits = *unit_bits_of
                                    .get(&f.offset)
                                    .unwrap_or(&((f.ty.size() * 8) as u32));
                                f.bit_offset = unit_bits - f.bit_offset - bw;
                            }
                        }
                    }
                }
                let fields_rc = Arc::new(fields);
                // 匿名 struct/union 不进 struct_defs：它没有可供引用的 tag 名，
                // 以空串为键登记只会污染 `typedef struct {} X;` 这类空类型的回查。
                if !nm.is_empty() {
                    self.struct_defs.insert(
                        nm.clone(),
                        (Arc::clone(&fields_rc), is_u, struct_align, reverse_sso, may_alias),
                    );
                }
                let ty = if is_u {
                    Type::Union(nm, fields_rc, struct_align, reverse_sso, may_alias)
                } else {
                    Type::Struct(nm, fields_rc, struct_align, reverse_sso, may_alias)
                };
                return Some(self.finish_type(ty, specifiers_only));
            } else if !nm.is_empty() {
                if let Some((f, _, a, reverse_sso, defined_may_alias)) = self.struct_defs.get(&nm) {
                    let f = Arc::clone(f);
                    let a = *a;
                    let reverse_sso = *reverse_sso;
                    let defined_may_alias = *defined_may_alias;
                    let may_alias = may_alias || defined_may_alias;
                    if may_alias != defined_may_alias {
                        self.struct_defs
                            .insert(nm.clone(), (Arc::clone(&f), is_u, a, reverse_sso, may_alias));
                    }
                    let ty = if is_u {
                        Type::Union(nm, f, a, reverse_sso, may_alias)
                    } else {
                        Type::Struct(nm, f, a, reverse_sso, may_alias)
                    };
                    return Some(self.finish_type(ty, specifiers_only));
                }
                // 不完整类型: 登记占位，待后续定义补全字段
                let empty = Arc::new(vec![]);
                self.struct_defs
                    .insert(nm.clone(), (Arc::clone(&empty), is_u, 0, false, may_alias));
                let ty = if is_u {
                    Type::Union(nm, empty, 0, false, may_alias)
                } else {
                    Type::Struct(nm, empty, 0, false, may_alias)
                };
                return Some(self.finish_type(ty, specifiers_only));
            }
            self.err_here(
                "E0003",
                "expected struct name or '{'",
                Some("struct/union definition needs a name or body: struct Name { ... }"),
            );
            return None;
        }
        if self.cur.kind == TokKind::KwEnum {
            self.advance();
            // 检测 enum 名前的属性: `enum __attribute__((packed)) E`
            let pre_enum_attrs = self.parse_attributes();
            let mut enum_packed = pre_enum_attrs.is_packed;
            // 非类型属性 (section, used 等) 存入 decl_attrs 供后续声明使用
            self.decl_attrs.merge(pre_enum_attrs);
            let nm = if self.cur.kind == TokKind::Ident {
                let n = self.cur.text.clone();
                self.advance();
                n
            } else {
                String::new()
            };
            // C23 底层类型: enum E : unsigned char { ... }
            // 仅允许整数类型说明符; packed 属性后续编码为 Some(SChar)
            let mut under_ty: Option<Box<QualType>> = None;
            if self.cur.kind == TokKind::Colon {
                self.advance();
                let mut uns = false;
                let mut lng = 0u8;
                let mut shrt = false;
                let mut b: Option<Type> = None;
                loop {
                    match self.cur.kind {
                        TokKind::KwSigned => {
                            self.advance();
                        },
                        TokKind::KwUnsigned => {
                            uns = true;
                            self.advance();
                        },
                        TokKind::KwInt => {
                            b = Some(Type::Int);
                            self.advance();
                        },
                        TokKind::KwChar => {
                            b = Some(Type::Char);
                            self.advance();
                        },
                        TokKind::KwShort => {
                            shrt = true;
                            self.advance();
                        },
                        TokKind::KwLong => {
                            lng += 1;
                            self.advance();
                        },
                        TokKind::KwBool => {
                            b = Some(Type::Bool);
                            self.advance();
                        },
                        // bool 关键字: 始终识别 (C23 关键字, 但 gnu11 下也常用)
                        TokKind::Ident if self.cur.text == "bool" => {
                            b = Some(Type::Bool);
                            self.advance();
                        },
                        TokKind::Ident if self.cur.text == "_BitInt" => {
                            self.advance();
                            let width = self.parse_bitint_width();
                            match width {
                                0..=8 => {
                                    b = Some(Type::Char);
                                },
                                9..=16 => {
                                    shrt = true;
                                },
                                17..=32 => {
                                    b = Some(Type::Int);
                                },
                                _ => {
                                    lng = 2;
                                },
                            }
                        },
                        _ => break,
                    }
                }
                if b.is_some() || uns || lng > 0 || shrt {
                    // 这一小段是 `_BitInt` 的底层类型推导，它自己的循环不区分 `signed`
                    // 关键字（只跟宽度/uns/lng/shrt 有关），`signed` 在这里按未显式书写处理。
                    under_ty = Some(Box::new(self.resolve_base(b, uns, lng, shrt, false).into()));
                }
            }
            if self.cur.kind == TokKind::LBrace {
                self.advance();
                let vs = self.parse_enum_body();
                if !self.expect(TokKind::RBrace, "'}'") {
                    return None;
                }
                let vals: Vec<(String, i64)> = vs
                    .iter()
                    .map(|(id, v)| (id.name.clone(), v.unwrap_or(0)))
                    .collect();
                let vals_rc = Arc::new(vals);
                // 检查 enum 体后的 __attribute__((packed/used/section/...))
                let post_enum_attrs = self.parse_attributes();
                enum_packed |= post_enum_attrs.is_packed;
                // 非类型属性存入 decl_attrs 供后续变量声明使用
                self.decl_attrs.merge(post_enum_attrs);
                // packed 属性优先: 编码为 1 字节有符号 (与旧行为一致)
                let under = if enum_packed {
                    Some(Box::new(Type::SChar.into()))
                } else {
                    under_ty.clone()
                };
                self.enum_defs
                    .insert(nm.clone(), (Arc::clone(&vals_rc), under.clone()));
                // C23: 枚举常量类型 = 枚举底层类型 (packed 为 GNU 扩展, 保持 int)
                let mut nv = 0i64;
                for (id, v) in &vs {
                    let val = v.unwrap_or(nv);
                    let cty = if enum_packed {
                        Type::Int
                    } else {
                        under_ty
                            .as_deref()
                            .map(|q| q.base.clone())
                            .unwrap_or(Type::Int)
                    };
                    self.enum_consts.insert(id.name.clone(), (val, cty));
                    // 最后一个成员取 i64::MAX 时 +1 溢出; 该游标此后不再使用,
                    // 隐式成员越界已由 parse_enum_body 诊断。
                    nv = val.saturating_add(1);
                }
                return Some(self.finish_type(Type::Enum(nm, vals_rc, under), specifiers_only));
            } else if !nm.is_empty() {
                if let Some((v, under)) = self.enum_defs.get(&nm) {
                    return Some(self.finish_type(
                        Type::Enum(nm, Arc::clone(v), under.clone()),
                        specifiers_only,
                    ));
                }
                // 前向声明带底层类型: 登记占位 (C23: enum E : unsigned char;)
                if let Some(u) = under_ty {
                    self.enum_defs
                        .insert(nm.clone(), (Arc::new(vec![]), Some(u.clone())));
                    return Some(
                        self.finish_type(
                            Type::Enum(nm, Arc::new(vec![]), Some(u)),
                            specifiers_only,
                        ),
                    );
                }
                return Some(
                    self.finish_type(Type::Enum(nm, Arc::new(vec![]), None), specifiers_only),
                );
            }
        }
        // typedef 引用
        if self.cur.kind == TokKind::Ident {
            if let Some(ty) = self.typedefs.get(&self.cur.text).cloned() {
                self.advance();
                let ty = self.resolve_type_latest(&ty);
                // typedef 名后的 __attribute__: 如 asmlinkage = __attribute__((aligned(4)))
                // 解析并存入 decl_attrs 供后续声明使用
                let td_attrs = self.parse_attributes();
                self.decl_attrs.merge(td_attrs);
                // 存储类/限定符可出现在 typedef 名**之后**（GNU old-style-declaration
                // 扩展，C11 6.7.1 也允许 declaration-specifiers 任意顺序）。
                // 内核 `libeth/xdp.h` 的 LIBETH_XDP_DEFINE_START 用
                // `__diag_ignore(GCC, 8, "-Wold-style-declaration")` 显式豁免，
                // 宏展开就是 `u32 static f(...)`；不在 typedef 分支消费它们，
                // 声明符解析会在 `static` 上报 E0004（idpf/xsk.c）。
                // 基本类型走第二个 loop 的 KwStatic/KwExtern/... 分支，
                // 而 typedef 名在此提前 return，故需补一遍同样的消费。
                loop {
                    match self.cur.kind {
                        TokKind::KwStatic => {
                            self.decl_storage.is_static = true;
                            self.advance();
                        },
                        TokKind::KwExtern => {
                            self.decl_storage.is_extern = true;
                            self.advance();
                        },
                        TokKind::KwRegister => {
                            self.decl_storage.is_register = true;
                            self.advance();
                        },
                        TokKind::KwInline => {
                            self.decl_attrs.is_inline = true;
                            self.advance();
                        },
                        TokKind::KwConst => {
                            self.spec_quals |= QualifierFlags::CONST;
                            self.advance();
                        },
                        TokKind::KwVolatile => {
                            self.spec_quals |= QualifierFlags::VOLATILE;
                            self.advance();
                        },
                        TokKind::KwRestrict => {
                            self.spec_quals |= QualifierFlags::RESTRICT;
                            self.advance();
                        },
                        _ => break,
                    }
                }
                return Some(self.finish_type(ty, specifiers_only));
            }
            if self.allow_named_type {
                let name = self.cur.text.clone();
                self.advance();
                return Some(self.finish_type(Type::Named(name), specifiers_only));
            }
            if specifiers_only
                && self.peek_decl_context()
                && base.is_none()
                && (self.has_storage_without_base(&base)
                    || self.opts.permissive
                    || self.opts.allow_implicit_int)
            {
                self.warn_here(
                    "W0001",
                    "type defaults to 'int' in declaration without a type specifier",
                    Some("add an explicit type such as 'int'"),
                );
                base = Some(Type::Int);
            } else {
                let name = self.cur.text.clone();
                if self.opts.permissive {
                    self.warn_here(
                        "W0002",
                        format!("unknown type '{}' treated as 'int' (-fpermissive)", name),
                        Some("declare the typedef or remove -fpermissive for strict checking"),
                    );
                    self.advance();
                    return Some(self.finish_type(Type::Int, specifiers_only));
                }
                self.diags.push(
                    Diagnostic::err(
                        "E0009",
                        format!("unknown type or typedef '{}'", name),
                        self.cur.span.clone(),
                    )
                    .with_hint("declare the typedef before using it"),
                );
                self.advance();
                return None;
            }
        }
        // 基本类型
        let mut is_complex = false;
        let mut is_imaginary = false;
        // 携带第一个 loop 中看到的 unsigned 标志
        if pre_unsigned {
            is_unsigned = true;
        }
        loop {
            // 注意: 浮点类 (float / double / long double / decimal) 与 _Complex
            // 复合 (例 `double _Complex z`), 故其 arm 不带 `break`, 让第二 loop
            // 继续消费后续修饰符. 整数类 (int / char / short / long / int128)
            // 与 _Bool / void / _Atomic 不与 _Complex 组合, 加 `break` 防止吞掉
            // 后续 declarator ident (例 `typedef _Bool _Bool;`).
            //
            // 段地址空间限定符：基类型**之后**的那个位置（`int __seg_gs *p`）只有这个
            // 循环能看到，所以它也必须走同一个入口。
            if self.try_consume_seg_qualifier() {
                continue;
            }
            match self.cur.kind {
                TokKind::KwComplex => {
                    is_complex = true;
                    self.advance();
                },
                TokKind::KwImaginary => {
                    is_imaginary = true;
                    self.advance();
                },
                // ISO/IEC TS 18661 / C23 扩展浮点类型 (`_FloatN` / `_FloatNx`)。
                // 第一个 loop 只覆盖 `_FloatN` 出现在**最前**的写法 (`_Float32x x`);
                // 当源码写成 `_Complex _Float32x` (`_Complex` 在前) 时, 第一个 loop
                // 已 break, 这里必须再认一遍 —— 否则基类型停在 None 且 `_Float32x`
                // 未被消费, declarator 解析会把它当成变量名而报
                // `expected ';', '=', '(', got Ident` (gcc-dg torture/float32x-complex.c)。
                // 退化映射与第一个 loop 逐字一致 (x86-64: f16/f32→float,
                // f32x/f64→double, f64x→long double, f128/f128x→binary128)。
                // 旧写法把 f128/f128x 也归到 long double, 于是 `_Complex _Float128`
                // inner 变成 x87 80-bit: 全局初始化写出 80-bit 位型、分量读写
                // 走 fld/fstp —— float128-complex.c 静默错值 (re=3 真值被读成 -5e-308)。
                // 不 break: 之后可能还有 `_Complex`/指针/declarator。
                TokKind::Ident
                    if matches!(
                        self.cur.text.as_str(),
                        "_Float16"
                            | "_Float32"
                            | "_Float32x"
                            | "_Float64"
                            | "_Float64x"
                            | "_Float128"
                            | "_Float128x"
                    ) =>
                {
                    base = Some(match self.cur.text.as_str() {
                        "_Float16" | "_Float32" => Type::Float,
                        "_Float32x" | "_Float64" => Type::Double,
                        "_Float64x" => Type::LongDouble,
                        _ => Type::Float128,
                    });
                    self.advance();
                },
                TokKind::KwInt => {
                    base = Some(Type::Int);
                    self.advance();
                },
                TokKind::KwChar => {
                    base = Some(Type::Char);
                    self.advance();
                },
                TokKind::KwShort => {
                    is_short = true;
                    self.advance();
                },
                TokKind::KwLong => {
                    is_long += 1;
                    self.advance();
                },
                TokKind::KwVoid => {
                    base = Some(Type::Void);
                    self.advance();
                    if !self.post_type_specifier_follows() {
                        break;
                    }
                },
                TokKind::KwBool => {
                    base = Some(Type::Bool);
                    self.advance();
                    if !self.post_type_specifier_follows() {
                        break;
                    }
                },
                TokKind::KwChar8 => {
                    base = Some(Type::Char8);
                    self.advance();
                    if !self.post_type_specifier_follows() {
                        break;
                    }
                },
                TokKind::KwChar16 => {
                    base = Some(Type::Char16);
                    self.advance();
                    if !self.post_type_specifier_follows() {
                        break;
                    }
                },
                TokKind::KwChar32 => {
                    base = Some(Type::Char32);
                    self.advance();
                    if !self.post_type_specifier_follows() {
                        break;
                    }
                },
                TokKind::KwFloat => {
                    base = Some(Type::Float);
                    self.advance();
                },
                TokKind::KwDouble => {
                    base = Some(Type::Double);
                    self.advance();
                },
                TokKind::KwDecimal32 => {
                    base = Some(Type::Float);
                    self.advance();
                },
                TokKind::KwDecimal64 => {
                    base = Some(Type::Double);
                    self.advance();
                },
                TokKind::KwDecimal128 => {
                    base = Some(Type::LongDouble);
                    self.advance();
                },
                TokKind::KwInt128 => {
                    base = Some(Type::Int128);
                    self.advance();
                    if !self.post_type_specifier_follows() {
                        break;
                    }
                },
                TokKind::KwUInt128 => {
                    base = Some(Type::UInt128);
                    self.advance();
                    if !self.post_type_specifier_follows() {
                        break;
                    }
                },
                TokKind::KwFract => {
                    base = Some(Type::Fract);
                    self.advance();
                    if !self.post_type_specifier_follows() {
                        break;
                    }
                },
                TokKind::KwAccum => {
                    base = Some(Type::Accum);
                    self.advance();
                    if !self.post_type_specifier_follows() {
                        break;
                    }
                },
                TokKind::KwSigned => {
                    // 以前只消费关键字不记事实，于是 `char`（C11 6.2.5p6：与 `signed char`
                    // 是**不同**的类型，只是表示相同）与 `signed char` 到了 `resolve_base`
                    // 里无法区分，只能两者都归 `SChar`。后果是同一件事两个出处：声明路径
                    // 给的 `const char *` 成员类型是 `Ptr(SChar,const)`，而 `parse_type`
                    // 写出来的 `const char *` 是 `Ptr(Char,const)` —— `__builtin_types_compatible_p`
                    // 对同一个类型答 0（实测 `typeof(o.s)` vs `const char *` 不一致，而 gcc 两形都是 1）。
                    // 真现场：`tools/objtool` 编不过 —— `check_vtype()` 里的
                    // `BUILD_BUG_ON_ZERO(!cpt(typeof(v), type))` 宽度算成 `-!!1 = -1`，
                    // 报 `error[E0012]: negative bit-field width`（4 个 OPT_STRING 站点）。
                    is_signed = true;
                    self.advance();
                },
                TokKind::KwUnsigned => {
                    is_unsigned = true;
                    self.advance();
                },
                // const/volatile/restrict 可在类型关键字之后出现
                // (如 `unsigned const char`), 在此消费
                TokKind::KwConst => {
                    self.spec_quals |= QualifierFlags::CONST;
                    self.advance();
                },
                TokKind::KwVolatile => {
                    self.spec_quals |= QualifierFlags::VOLATILE;
                    self.advance();
                },
                TokKind::KwRestrict => {
                    self.spec_quals |= QualifierFlags::RESTRICT;
                    self.advance();
                },
                // _BitInt(N): C23 定宽整数类型 (也在第一个 loop 中处理,但 unsigned 在第二个 loop)
                TokKind::Ident if self.cur.text == "_BitInt" => {
                    self.advance();
                    let width = self.parse_bitint_width();
                    match width {
                        0..=8 => {
                            base = Some(Type::Char);
                        },
                        9..=16 => {
                            is_short = true;
                        },
                        17..=32 => {
                            base = Some(Type::Int);
                        },
                        _ => {
                            is_long = 2;
                        },
                    }
                },
                // constexpr: C23 编译期常量声明.
                // 变量: 隐含 const, 必须以常量表达式初始化
                // 函数: 等价 inline + always_inline
                TokKind::Ident if self.cur.text == "constexpr" => {
                    self.decl_attrs.is_always_inline = true;
                    self.decl_attrs.is_constexpr = true;
                    self.spec_quals |= QualifierFlags::CONST;
                    self.advance();
                },
                // 函数说明符/存储类可出现在类型之后: int inline, int static 等
                TokKind::KwInline => {
                    self.decl_attrs.is_inline = true;
                    self.advance();
                },
                TokKind::KwStatic => {
                    self.decl_storage.is_static = true;
                    self.advance();
                },
                TokKind::KwExtern => {
                    self.decl_storage.is_extern = true;
                    self.advance();
                },
                TokKind::KwRegister => {
                    self.decl_storage.is_register = true;
                    self.advance();
                },
                // C23 alignas(N) / alignas(type); _Alignas 为 C11 拼写
                // 可出现在类型关键字之后: unsigned short _Alignas(16) in[SIZE]
                TokKind::Ident
                    if (self.cur.text == "alignas" && self.opts.is_c23)
                        || self.cur.text == "_Alignas" =>
                {
                    self.advance();
                    if self.cur.kind == TokKind::LParen {
                        self.advance();
                        if self.is_type_start() && self.cur.kind != TokKind::Number {
                            // alignas(type): 取该类型的对齐值
                            if let Some(t) = self.parse_type() {
                                let a = t.align();
                                let cur = self.decl_attrs.alignment.unwrap_or(0);
                                self.decl_attrs.alignment = Some(cur.max(a));
                            }
                        } else {
                            // alignas(常量表达式): 编译期求值
                            if let Some(e) = self.parse_expr_bp(2) {
                                if let Ok(v) = crate::const_eval::eval(&e) {
                                    if v > 0 {
                                        let cur = self.decl_attrs.alignment.unwrap_or(0);
                                        self.decl_attrs.alignment = Some(cur.max(v as usize));
                                    }
                                }
                            }
                        }
                        if self.cur.kind == TokKind::RParen {
                            self.advance();
                        }
                    }
                },
                // __attribute__: 在类型关键字后面出现, 解析并合并到 decl_attrs
                // 例如: int __attribute__((vector_size(16))) v;
                TokKind::Ident if self.cur.text == "__attribute__" => {
                    let attrs = self.parse_attributes();
                    self.decl_attrs.merge(attrs);
                },
                // __asm__("label"): 在类型后面出现, 跳过
                TokKind::Ident if self.cur.text == "__asm__" || self.cur.text == "__asm" => {
                    self.skip_asm_label();
                },
                // __extension__: GNU 扩展, 抑制警告, 直接跳过
                TokKind::Ident if self.cur.text == "__extension__" => {
                    self.advance();
                },
                // _Noreturn: 函数说明符, 可出现在基类型之后 (`void _Noreturn f()`)
                TokKind::Ident if self.cur.text == "_Noreturn" => {
                    self.decl_attrs.is_noreturn = true;
                    self.advance();
                },
                // _Thread_local / __thread: 存储类, 可出现在类型之后
                TokKind::Ident
                    if self.cur.text == "_Thread_local" || self.cur.text == "__thread" =>
                {
                    self.decl_storage.is_thread_local = true;
                    self.advance();
                },
                _ => break,
            }
        }
        // 消耗类型后的内核属性宏 (仅在后面是标识符或指针时, 避免误吞函数名)
        //
        // `__seg_*` 必须排除：它们不是「可以丢掉的属性宏」，而是改变内存访问位置的类型
        // 限定符 —— 被这个循环吞掉就是静默按普通地址访问（与 gcc 产物不一致）。
        while self.cur.kind == TokKind::Ident
            && self.cur.text.starts_with("__")
            && !self.typedefs.contains_key(&self.cur.text)
            && self.cur.text != "__attribute__"
            && self.cur.text != "__asm__"
            && self.cur.text != "__asm"
            && !Self::seg_qualifier_text(&self.cur.text)
            && self.peek_declarator_start()
        {
            self.advance();
        }
        if base.is_some() || is_unsigned || is_long > 0 || is_short || is_complex || is_imaginary {
            // C99 6.7.2: `_Complex` alone (no base type, no unsigned/long/short)
            // defaults to `_Complex double`. `_Imaginary` alone defaults to
            // `_Imaginary double`. But `_Complex unsigned`, `_Complex long`,
            // `_Complex short` must NOT default to double — they need an
            // integer base. resolve_base already handles the implicit int
            // rule for those cases.
            let base = if base.is_none()
                && (is_complex || is_imaginary)
                && !is_unsigned
                && is_long == 0
                && !is_short
            {
                Some(Type::Double)
            } else {
                base
            };
            let ty = self.resolve_base(base, is_unsigned, is_long, is_short, is_signed);
            // __attribute__((mode(...))): 在 vector_size 之前应用到基类型
            // 例如: int __attribute__((mode(DI))) __attribute__((vector_size(16)))
            // 先将 int 覆盖为 DI (8 bytes), 然后 vector_size(16) 计算 count=2
            let ty = if let Some(ref mode) = self.decl_attrs.mode_name {
                let is_uns = matches!(
                    ty,
                    Type::UInt | Type::ULong | Type::ULongLong | Type::UChar | Type::UShort
                );
                if let Some(mode_ty) = self.mode_to_type(mode, is_uns) {
                    mode_ty
                } else {
                    ty
                }
            } else {
                ty
            };
            let ty = if is_complex {
                Type::Complex(Box::new(ty.into()))
            } else if is_imaginary {
                // C99 6.2.5p11: _Imaginary 仅可与浮点类型组合
                if !matches!(ty, Type::Float | Type::Double | Type::LongDouble) {
                    self.err_here(
                        "E0003",
                        "_Imaginary requires a floating-point type".to_string(),
                        Some("use _Imaginary float, _Imaginary double, or _Imaginary long double"),
                    );
                }
                Type::Imaginary(Box::new(ty.into()))
            } else {
                ty
            };
            Some(self.finish_type(ty, specifiers_only))
        } else {
            self.err_here(
                "E0003",
                format!("expected type, got {:?}", self.cur.kind),
                Some("use a known type like int, void, or a typedef/struct/enum"),
            );
            None
        }
    }

    /// `signed` = 源里**显式写了** `signed` 关键字。plain `char` 必须保留 `Type::Char`
    /// （它与 `signed char` 是不同的类型，见上面 `KwSigned` 那段），只有真写了 `signed`
    /// 才给 `SChar`。以前没有这个入参，两形被迫合流。
    fn resolve_base(
        &self,
        base: Option<Type>,
        uns: bool,
        long: u8,
        short: bool,
        signed: bool,
    ) -> Type {
        if let Some(
            ty @ (Type::Struct(_, _, _, _, _)
            | Type::Union(_, _, _, _, _)
            | Type::Enum(_, _, _)
            | Type::Atomic(_)
            | Type::Array(_, _)),
        ) = base
        {
            return ty;
        }
        match (base, uns, long, short) {
            (Some(Type::Void), ..) => Type::Void,
            (Some(Type::Bool), ..) => Type::Bool,
            (Some(Type::Char16), ..) => Type::Char16,
            (Some(Type::Char32), ..) => Type::Char32,
            (Some(Type::Int128), true, ..) => Type::UInt128,
            (Some(Type::Int128), false, ..) => Type::Int128,
            (Some(Type::UInt128), ..) => Type::UInt128,
            (Some(Type::Float), ..) => Type::Float,
            (Some(Type::Double), _, 0, _) => Type::Double,
            (Some(Type::Double), _, _, _) => Type::LongDouble,
            (Some(Type::LongDouble), ..) => Type::LongDouble, // _Decimal128 直接映射
            (Some(Type::Float128), ..) => Type::Float128,
            (Some(Type::Fract), ..) => Type::Fract,
            (Some(Type::Accum), ..) => Type::Accum,
            (Some(Type::Char), false, ..) if signed => Type::SChar,
            (Some(Type::Char), false, ..) => Type::Char,
            (Some(Type::Char), true, ..) => Type::UChar,
            (_, _, _, true) if uns => Type::UShort,
            (_, _, _, true) => Type::Short,
            (_, true, 0, _) => Type::UInt,
            (_, true, 1, _) => Type::ULong,
            (_, true, _, _) => Type::ULongLong,
            (_, false, 0, false) => Type::Int,
            (_, false, 1, _) => Type::Long,
            (_, false, _, _) => Type::LongLong,
            // 仅有修饰符无基类型时, 默认基类型为 int (C 标准隐式 int 规则)
            _ => Type::Int,
        }
    }

    /// `__seg_*` 段寄存器地址空间限定符的字面量集合。
    /// gcc 只接受 `fs`/`gs` 两个，dcc 另外四个（cs/ds/es/ss）也解析但不生段前缀，
    /// 因为现存语料里出现过它们。
    fn seg_qualifier_text(text: &str) -> bool {
        matches!(
            text,
            "__seg_fs" | "__seg_gs" | "__seg_cs" | "__seg_ds" | "__seg_es" | "__seg_ss"
        )
    }

    /// `(` 后紧跟 `__attribute__` 或段限定符 `__seg_*`: 括号化的函数指针
    /// 声明符把属性写在 `*` **前面**（`(__attribute__((ms_abi)) *fp)`）。
    ///
    /// 各条声明符路径都必须在「基类型的 `*` 已吃完」的位置判它: 基类型本身
    /// 带指针时（`efi_char16_t *(__efiapi *cb)(...)`）若检查发生在
    /// `parse_ptr_suffix` 之前, cur 还停在基类型的 `*` 上, 永远看不到这个 `(`,
    /// 于是 `__attribute__` 被当成声明符名字（efistub.h:184/216 共 35 条
    /// E0001/E0003）。
    fn paren_decl_attr_ahead(&self) -> bool {
        self.cur.kind == TokKind::LParen
            && self.peek.kind == TokKind::Ident
            && (self.peek.text == "__attribute__" || Self::seg_qualifier_text(&self.peek.text))
    }

    /// 当前 token 是 `__seg_*` 时：记录到 `spec_addr_space` 并消费它，返回是否消费。
    ///
    /// 这是段限定符的**唯一**入口：声明说明符循环（基类型之前与之后两个）、
    /// `skip_ptr_qualifiers`（基类型与 `*` 之间、`*` 与名字之间）全部走它。以前只有
    /// 第一个循环有这条 arm，于是 `int __seg_gs *p`（限定符在基类型之后）被下面那个
    /// 「吞掉 `__` 开头的内核属性宏」的循环静默吃掉 —— 实测只有 `__seg_gs int *p` 能
    /// 活到 codegen，两者语义相同但只有一个发 `%gs:`，那是比不发更危险的 silently-wrong。
    fn try_consume_seg_qualifier(&mut self) -> bool {
        if self.cur.kind != TokKind::Ident || !Self::seg_qualifier_text(&self.cur.text) {
            return false;
        }
        if matches!(self.spec_addr_space, AddrSpace::None) {
            self.spec_addr_space = AddrSpace::from_ident(&self.cur.text);
        }
        self.advance();
        true
    }

    fn skip_ptr_qualifiers(&mut self) {
        while matches!(
            self.cur.kind,
            TokKind::KwConst | TokKind::KwVolatile | TokKind::KwAtomic | TokKind::KwRestrict
        ) || (self.cur.kind == TokKind::Ident
            && matches!(
                self.cur.text.as_str(),
                "__restrict__"
                    | "__restrict"
                    | "__const__"
                    | "__const"
                    | "__volatile__"
                    | "__volatile"
                    | "__attribute__"
                    | "_ms_restrict"
                    | "_restrict"
            )
            || Self::seg_qualifier_text(&self.cur.text))
        {
            // 段地址空间限定符走唯一入口（记录到 spec_addr_space 并消费），不在
            // const/volatile/restrict 那一族里重复处理。
            let seg_text = self.cur.text.clone();
            if Self::seg_qualifier_text(&seg_text) {
                self.try_consume_seg_qualifier();
                continue;
            }
            if self.cur.text == "__attribute__" {
                // 属性不能丢：它属于本声明符（见 `declarator_attrs` 的理由说明）。
                let seen = self.parse_attributes();
                self.declarator_attrs = Self::merge_attrs(self.declarator_attrs.clone(), seen);
            } else {
                // Capture const/volatile/atomic/restrict qualifiers
                // that appear after * in the declarator
                match self.cur.kind {
                    TokKind::KwConst => self.decl_quals |= QualifierFlags::CONST,
                    TokKind::KwVolatile => self.decl_quals |= QualifierFlags::VOLATILE,
                    TokKind::KwAtomic => self.decl_quals |= QualifierFlags::ATOMIC,
                    TokKind::KwRestrict => self.decl_quals |= QualifierFlags::RESTRICT,
                    TokKind::Ident
                        if self.cur.text == "__const__" || self.cur.text == "__const" =>
                    {
                        self.decl_quals |= QualifierFlags::CONST
                    },
                    TokKind::Ident
                        if self.cur.text == "__volatile__" || self.cur.text == "__volatile" =>
                    {
                        self.decl_quals |= QualifierFlags::VOLATILE
                    },
                    TokKind::Ident
                        if self.cur.text == "__restrict__"
                            || self.cur.text == "__restrict"
                            || self.cur.text == "_ms_restrict"
                            || self.cur.text == "_restrict" =>
                    {
                        self.decl_quals |= QualifierFlags::RESTRICT
                    },
                    _ => {
                        // Address space qualifiers are consumed above via the single
                        // `try_consume_seg_qualifier` entry point, so anything landing
                        // here that is still an identifier is a genuinely unknown
                        // qualifier token.
                        if self.cur.kind == TokKind::Ident {
                            self.warn_here(
                                "W1014",
                                format!(
                                    "unknown qualifier token '{}' in pointer declarator",
                                    self.cur.text
                                ),
                                Some("expected const, volatile, atomic, or restrict"),
                            );
                        }
                    },
                }
                self.advance();
            }
        }
    }

    fn parse_ptr_suffix(&mut self, ty: Type) -> Type {
        // 两条指针后缀路必须共用一份实现：以前 `parse_ptr_suffix`（声明、字段、typedef 走）
        // 不把声明说明符的限定符落到 pointee，而 `parse_ptr_suffix_with_quals`（类型名走）
        // 会落 ⇒ 同一个 `const char *` 得到两种类型，`typeof(b)` 与写出来的 `const char *`
        // 判不兼容（gcc 两形都是 1），连带把 objtool 的
        // `BUILD_BUG_ON_ZERO(!cpt(typeof(v), const char **))` 算成宽 -1 ⇒ E0012。
        // 现在统一成：只要真的吃掉第一颗 `*`，`spec_quals` 就穿过它落到 pointee 上；
        // 没有 `*`（`const char c`）时限定符留在 `spec_quals` 里给声明自身用。
        self.skip_ptr_qualifiers();
        let inner_quals = if self.cur.kind == TokKind::Star {
            let q = self.spec_quals;
            self.spec_quals = QualifierFlags::NONE;
            q
        } else {
            QualifierFlags::NONE
        };
        self.parse_ptr_suffix_with_quals(ty, inner_quals)
    }

    /// 类似 parse_ptr_suffix, 但在创建指针时将限定符应用到内部类型.
    /// 用于处理 `T const *p` 中 const 属于 pointed-to 类型的情况.
    ///
    /// 与 parse_ptr_suffix 一致: 若当前 * 之后还有下一层 *, 刚收集到的
    /// 限定符属于当前这个中间指针, 必须清空 decl_quals, 避免跨层传染到
    /// 最外层变量本身的 var_quals. 若没有下一层 *, decl_quals 保留为
    /// 最外层变量自身的限定符, 由调用方读取.
    fn parse_ptr_suffix_with_quals(&mut self, mut ty: Type, inner_quals: QualifierFlags) -> Type {
        let mut first = true;
        // 上一颗 `*` 之后写下的限定符修饰的是「刚建好的那个指针类型」本身，
        // 也就是下一颗 `*` 的 pointee。必须挂到下一层 QualType 的 quals 上；
        // 旧实现只把它存进 decl_quals（变量自身限定符），遇到下一颗 `*`
        // 就清空丢弃。后果：`const struct attribute *const *` 与
        // `const struct attribute **` 被当成同一个类型 —— 实测
        // include/linux/sysfs.h:290 的 ATTRIBUTE_GROUPS 里 _Generic 选不中
        // 任何分支（drivers/edac/edac_pci_sysfs.c:143、
        // drivers/platform/x86/bitland-mifs-wmi.c:597）。
        let mut trailing_quals = QualifierFlags::NONE;
        loop {
            if self.cur.kind != TokKind::Star {
                break;
            }
            self.advance();
            // 将内部限定符应用到第一次指针创建时的内部类型
            //
            // 地址空间限定符 (`__seg_gs` / `__seg_fs`) 与 const 同侧：它属于 **pointee**，
            // 所以必须在这第一条 `*` 上落进 QualType（`T __seg_gs *p` 的段前缀由解引用
            // 那一侧读出来）。旧代码把它硬写成 `AddrSpace::None`，于是「基类型后、`*` 前」
            // 这个 gcc 认可的位置上的段限定符全部被静默丢掉 —— 实测只有 decl-specifier
            // 位置（`__seg_gs T *f(void)`）能活到 codegen。
            let addr_space = if first { self.spec_addr_space } else { AddrSpace::None };
            // 本轮是不是第一条 `*`：必须在下面把 `first` 清掉**之前**抓住，
            // 否则限定符那条判据会读到一个已经被推进的 false。
            let first_star = first;
            if first {
                self.spec_addr_space = AddrSpace::None;
                first = false;
            }
            let inner = QualType {
                base: ty.clone(),
                // 内部限定符属于**第一条** `*` 的算子对象；中间层的限定符
                // 来自上一颗 `*` 之后写下的 trailing_quals。逐层都加就
                // 把 `const char **` 做成了 `const char *const *`。
                quals: if first_star { inner_quals } else { trailing_quals },
                addr_space,
            };
            ty = Type::Ptr(Box::new(inner));
            // 本条 * 之后的限定符：先清空，skip_ptr_qualifiers 才只装本条
            // 量（它是累加语义）。
            self.decl_quals = QualifierFlags::NONE;
            self.skip_ptr_qualifiers();
            trailing_quals = self.decl_quals;
            self.decl_quals = QualifierFlags::NONE;
            if self.cur.kind != TokKind::Star {
                // 没有下一层 *: 末尾限定符是最外层变量自身的, 交回调用方.
                self.decl_quals = trailing_quals;
                trailing_quals = QualifierFlags::NONE;
            }
        }
        ty
    }

    /// 解析 __attribute__((vector_size(N))) 等属性, 返回可能包装为 Vector 的类型
    /// 仅在确认是 vector_size/vector_size 属性时才消费 token,
    /// 其他 __attribute__ 保留给后续解析 (如 __attribute__((used))).
    fn try_parse_vector_attr(&mut self, ty: Type) -> Type {
        if self.cur.kind != TokKind::Ident || self.cur.text != "__attribute__" {
            return ty;
        }
        // 保存状态: 仅在确认是 vector_size 时才消费
        let saved_cur = self.cur.clone();
        let saved_peek = self.peek.clone();
        let saved_pos = self.lex.pos;
        let saved_line = self.lex.line;
        let saved_col = self.lex.col;
        self.advance(); // __attribute__
        if self.cur.kind != TokKind::LParen {
            self.cur = saved_cur;
            self.peek = saved_peek;
            self.lex.pos = saved_pos;
            self.lex.line = saved_line;
            self.lex.col = saved_col;
            return ty;
        }
        self.advance(); // (
        if self.cur.kind != TokKind::LParen {
            self.cur = saved_cur;
            self.peek = saved_peek;
            self.lex.pos = saved_pos;
            self.lex.line = saved_line;
            self.lex.col = saved_col;
            return ty;
        }
        self.advance(); // (
                        // 解析 vector_size(N) (含 __vector_size__ 别名)
        if self.cur.kind == TokKind::Ident
            && (self.cur.text == "vector_size" || self.cur.text == "__vector_size__")
        {
            self.advance(); // vector_size
            if self.cur.kind == TokKind::LParen {
                self.advance(); // (
                let size = if let Some(e) = self.parse_expr_bp(2) {
                    if let Ok(v) = crate::const_eval::eval(&e) {
                        v as usize
                    } else {
                        16
                    }
                } else {
                    16
                };
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                } // )
                let elem_size = ty.size().max(1);
                let count = size / elem_size;
                // 消耗 ))
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                }
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                }
                return Type::Vector(Box::new(ty.into()), count);
            }
        }
        // 非 vector_size 属性: 恢复状态, 保留给后续解析
        self.cur = saved_cur;
        self.peek = saved_peek;
        self.lex.pos = saved_pos;
        self.lex.line = saved_line;
        self.lex.col = saved_col;
        ty
    }

    fn parse_field_declarator(&mut self, spec: Type) -> (Type, String) {
        // 声明符整体被额外括号包裹 (C11 6.7.6 允许任意层 `( declarator )`):
        //   void ((*build_x_init)(struct a *, struct b *));
        // 内核现场: mlx5 dr_ste.h:112 的 DR_STE_CTX_BUILDER 宏展开成
        // `void ((*build_<field>_init)(...));` 作为 struct mlx5dr_ste_ctx
        // 成员。此前这里只认 `( *`（peek 为 `*`）, 遇到 `( (` 两个分支都不
        // 命中, 名字为空、外层括号留给下一个成员, 于是 parse_fields 在 `(`
        // 处再次进入 parse_decl_specifiers 报 E0003。
        // 递归进内层后 `(*name)(params)` 由下面的函数指针分支正确处理
        // （Ptr(Func(ret, params))），回头吃掉外层右括号即可。
        if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::LParen {
            let sv = self.save_parse_state();
            self.advance(); // 外层 (
            let (ity, inm) = self.parse_field_declarator(spec.clone());
            if !inm.is_empty() && self.cur.kind == TokKind::RParen {
                self.advance(); // 外层 )
                return (ity, inm);
            }
            // 内层不是完整的命名声明符（如 `(*(*f)(void))(void)` 这类
            // 外层还带后缀的形态）、或括号未闭合: 回滚走原有各分支。
            self.restore_parse_state(&sv);
        }
        // 函数指针字段: type (*name)(params) / type (*name[N])(params)
        // 也处理: type (__attribute__((...)) *name)(params)
        let mut is_func_ptr = false;
        if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Star {
            self.advance(); // (
            self.advance(); // *
            is_func_ptr = true;
        } else if self.cur.kind == TokKind::LParen
            && self.peek.kind == TokKind::Ident
            && self.peek.text == "__attribute__"
        {
            self.advance(); // (
            self.skip_attributes();
            if self.cur.kind == TokKind::Star {
                self.advance(); // *
                is_func_ptr = true;
            }
        }
        if is_func_ptr {
            // 跳过可能的 const/volatile/restrict 限定符与段寄存器限定符
            // (__seg_fs/__seg_gs 等): 与 parse_ptr_suffix / parse_func_ptr_inner
            // 同步, 避免函数指针字段声明符报 E0001.
            self.skip_ptr_qualifiers();
            // 收集括号内的多级指针: (**name), (***name) 等
            // 第一颗 * 已在上方 is_func_ptr 分支消费, 这里继续收集后续 *
            let mut ptr_depth: usize = 1;
            while self.cur.kind == TokKind::Star {
                self.advance();
                self.skip_ptr_qualifiers();
                ptr_depth += 1;
            }
            // 嵌套函数指针字段: void (*(*xDlSym)(params))(void)
            // 即括号内是 (* 后跟另一个 (*name)(params) 形式的声明符,
            // 而非直接是标识符名字。
            if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Star {
                // 递归处理内层 (*name)(params): 把它当作一个独立的函数指针字段
                // 声明符来解析, 返回其类型 (应为 Ptr(Func(...))) 与名字。
                let (inner_ty, inner_nm) = self.parse_field_declarator(spec.clone());
                // 内层解析完之后, 关闭外层 (*name) 的右括号由调用方继续;
                // 但因为我们已经消费了内层的 `(`, 需要额外消费外层关闭 `)`
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                }
                // 用名字的返回值
                let nm = inner_nm;
                // 解析外层函数参数列表: 形如 )(void) 中的 (void)
                let ty = if self.cur.kind == TokKind::LParen {
                    self.advance();
                    let params = self.parse_params().unwrap_or_default();
                    if self.cur.kind == TokKind::RParen {
                        self.advance();
                    }
                    // 内层返回类型就是 inner_ty (Ptr(Func(...)) 即函数指针)
                    let func_ty = Type::Func(
                        Box::new(inner_ty.clone().into()),
                        params.iter().map(|p| p.ty.clone().into()).collect(),
                    );
                    // 按 ptr_depth 包裹指针
                    let mut wrapped: Type = func_ty;
                    for _ in 0..ptr_depth {
                        wrapped = Type::Ptr(Box::new(wrapped.into()));
                    }
                    wrapped
                } else {
                    let mut wrapped: Type = inner_ty;
                    for _ in 1..ptr_depth {
                        wrapped = Type::Ptr(Box::new(wrapped.into()));
                    }
                    wrapped
                };
                return (ty, nm);
            }
            // 括号包住的名字带数组后缀: (*(name[N]))[M]
            // 内核现场: spca508.c:1339 `static const u16 (*(init_data_tb[]))[2]`。
            // 名字数组是声明符最外层，维度留到 ty 建好后包；
            // 旧代码对 `(` name 直接按参数表处理，E0003/E0001 连发。
            let mut name_array_dims: Vec<ArraySize> = Vec::new();
            let nm = if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Ident {
                self.advance(); // (
                let n = self.cur.text.clone();
                self.advance();
                while self.cur.kind == TokKind::LBracket {
                    self.advance();
                    let arr_size = if self.cur.kind != TokKind::RBracket {
                        let e = self.parse_expr().unwrap_or(Expr::Int {
                            v: 0,
                            span: Span::point("", 0, 0),
                            ty: Type::Int,
                        });
                        if let Ok(v) = crate::const_eval::eval(&e) {
                            ArraySize::Const(v.max(0) as usize)
                        } else {
                            match &e {
                                Expr::Int { v, .. } => ArraySize::Const(*v as usize),
                                _ => ArraySize::Var(Box::new(e)),
                            }
                        }
                    } else {
                        ArraySize::Const(0)
                    };
                    let _ = self.expect(TokKind::RBracket, "']'");
                    name_array_dims.push(arr_size);
                }
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                }
                n
            } else if self.cur.kind == TokKind::Ident {
                let n = self.cur.text.clone();
                self.advance();
                n
            } else {
                String::new()
            };
            // 可选数组维: (*fns[32])
            let mut array_sizes = Vec::new();
            while self.cur.kind == TokKind::LBracket {
                self.advance();
                let arr_size = if self.cur.kind != TokKind::RBracket {
                    let e = self.parse_expr().unwrap_or(Expr::Int {
                        v: 0,
                        span: Span::point("", 0, 0),
                        ty: Type::Int,
                    });
                    // 整型常量表达式按标准折叠为编译期常量, 否则保留为 VLA
                    if let Ok(v) = crate::const_eval::eval(&e) {
                        ArraySize::Const(v.max(0) as usize)
                    } else {
                        match &e {
                            Expr::Int { v, .. } => ArraySize::Const(*v as usize),
                            _ => ArraySize::Var(Box::new(e)),
                        }
                    }
                } else {
                    ArraySize::Const(0)
                };
                let _ = self.expect(TokKind::RBracket, "']'");
                array_sizes.push(arr_size);
            }
            if self.cur.kind == TokKind::RParen {
                self.advance();
            }
            // 处理 `(*name)[N]` 形式: 指向数组的指针
            // 例如: pmd_t (*early_pgts)[512] = ...;
            let mut outer_array_sizes = Vec::new();
            while self.cur.kind == TokKind::LBracket {
                self.advance();
                let arr_size = if self.cur.kind != TokKind::RBracket {
                    let e = self.parse_expr().unwrap_or(Expr::Int {
                        v: 0,
                        span: Span::point("", 0, 0),
                        ty: Type::Int,
                    });
                    if let Ok(v) = crate::const_eval::eval(&e) {
                        ArraySize::Const(v.max(0) as usize)
                    } else {
                        match &e {
                            Expr::Int { v, .. } => ArraySize::Const(*v as usize),
                            _ => ArraySize::Var(Box::new(e)),
                        }
                    }
                } else {
                    ArraySize::Const(0)
                };
                let _ = self.expect(TokKind::RBracket, "']'");
                outer_array_sizes.push(arr_size);
            }
            let mut ty = if self.cur.kind == TokKind::LParen {
                self.advance();
                let params = self.parse_params().unwrap_or_default();
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                }
                let func_ty = Type::Func(
                    Box::new(spec.into()),
                    params.iter().map(|p| p.ty.clone().into()).collect(),
                );
                // 按 ptr_depth 包裹指针: (**name)(params) -> Ptr(Ptr(Func(...)))
                let mut ty: Type = func_ty;
                for _ in 0..ptr_depth {
                    ty = Type::Ptr(Box::new(ty.into()));
                }
                for sz in array_sizes.into_iter().rev() {
                    ty = Type::Array(Box::new(ty.into()), sz);
                }
                ty
            } else {
                // 处理 `(*name)[N]` 形式: 指向数组的指针
                // 类型构造: Ptr(Array(spec, N)) 而非 Array(Ptr(spec), N)
                if !outer_array_sizes.is_empty() {
                    // 先构造内层数组类型: Array(spec, N1, N2, ...)
                    let mut inner_ty = spec;
                    for sz in outer_array_sizes.into_iter().rev() {
                        inner_ty = Type::Array(Box::new(inner_ty.into()), sz);
                    }
                    // 然后构造指针类型: Ptr(inner_array)
                    let mut ty = Type::Ptr(Box::new(inner_ty.into()));
                    // 最后处理 (*name[N]) 形式的内层数组
                    for sz in array_sizes.into_iter().rev() {
                        ty = Type::Array(Box::new(ty.into()), sz);
                    }
                    ty
                } else {
                    let mut ty = Type::Ptr(Box::new(spec.into()));
                    for sz in array_sizes.into_iter().rev() {
                        ty = Type::Array(Box::new(ty.into()), sz);
                    }
                    ty
                }
            };
            // 名字数组是声明符最外层: (*(name[N]))[M] 的 `name[N]`
            for sz in name_array_dims.into_iter().rev() {
                ty = Type::Array(Box::new(ty.into()), sz);
            }
            (ty, nm)
        } else {
            let mut ty = self.parse_ptr_suffix(spec);
            // `void *(*name)(params)`：指针后再跟函数指针声明符
            // 属性/段限定符写在 `*` 前: `void *(__attribute__((...)) *name)(params)`
            // （efistub.h:202/204 的 `efi_char16_t *(__efiapi *...)(...)`）
            let mut attr_before_star = false;
            if self.paren_decl_attr_ahead() {
                let sv = self.save_parse_state();
                self.advance(); // (
                self.skip_attributes();
                self.skip_ptr_qualifiers();
                if self.cur.kind == TokKind::Star {
                    attr_before_star = true;
                } else {
                    self.restore_parse_state(&sv);
                }
            }
            if attr_before_star
                || (self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Star)
            {
                if !attr_before_star {
                    self.advance(); // (
                }
                self.advance(); // *
                                // 跳过可能的 const/volatile/restrict 限定符与段寄存器限定符
                                // (__seg_fs/__seg_gs 等): 与 parse_ptr_suffix / parse_func_ptr_inner
                                // 同步, 避免函数指针字段声明符报 E0001.
                self.skip_ptr_qualifiers();
                // 嵌套函数指针: void *(*(*f)(inner_params))(outer_params)
                // 在第一个 (* 之后又遇到 ( 和 *, 即内层 (*f)(...) 声明符.
                if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Star {
                    // 递归解析内层 (*f)(inner_params), 返回内层函数指针类型和名字
                    let (inner_ty, nm) = self.parse_field_declarator(ty.clone());
                    // 消费内层声明符后的外层右括号 )
                    if self.cur.kind == TokKind::RParen {
                        self.advance();
                    }
                    // 解析外层函数参数列表 (outer_params)
                    if self.cur.kind == TokKind::LParen {
                        self.advance();
                        let params = self.parse_params().unwrap_or_default();
                        if self.cur.kind == TokKind::RParen {
                            self.advance();
                        }
                        // 外层函数返回值就是内层函数指针 (inner_ty)
                        let func_ty = Type::Func(
                            Box::new(inner_ty.into()),
                            params.iter().map(|p| p.ty.clone().into()).collect(),
                        );
                        ty = Type::Ptr(Box::new(func_ty.into()));
                    } else {
                        ty = Type::Ptr(Box::new(inner_ty.into()));
                    }
                    return (ty, nm);
                }
                let nm = if self.cur.kind == TokKind::Ident {
                    let n = self.cur.text.clone();
                    self.advance();
                    n
                } else {
                    String::new()
                };
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                }
                if self.cur.kind == TokKind::LParen {
                    self.advance();
                    let params = self.parse_params().unwrap_or_default();
                    if self.cur.kind == TokKind::RParen {
                        self.advance();
                    }
                    let func_ty = Type::Func(
                        Box::new(ty.into()),
                        params.iter().map(|p| p.ty.clone().into()).collect(),
                    );
                    ty = Type::Ptr(Box::new(func_ty.into()));
                } else {
                    ty = Type::Ptr(Box::new(ty.into()));
                }
                return (ty, nm);
            }
            // 括号化声明符 (非函数指针): `T *(a[4]);` / `void *(v[2]);`。
            // 括号里是名字+数组维, 括号外的指针绑定元素类型 ⇒ Array(Ptr(T), 4)。
            // 以前这里名字为空、括号被当成下一个成员的类型起始 ⇒ E0003。
            // 真树现场: drivers/video/fbdev/matrox/matroxfb_base.h:386
            //   `struct matroxfb_driver* (drivers[MATROXFB_MAX_FB_DRIVERS]);`
            if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Ident {
                self.advance(); // (
                let nm = if self.cur.kind == TokKind::Ident {
                    let n = self.cur.text.clone();
                    self.advance();
                    n
                } else {
                    String::new()
                };
                let mut inner_dims = Vec::new();
                while self.cur.kind == TokKind::LBracket {
                    self.advance();
                    let arr_size = if self.cur.kind != TokKind::RBracket {
                        let e = self.parse_expr().unwrap_or(Expr::Int {
                            v: 0,
                            span: Span::point("", 0, 0),
                            ty: Type::Int,
                        });
                        if let Ok(v) = crate::const_eval::eval(&e) {
                            ArraySize::Const(v.max(0) as usize)
                        } else {
                            match &e {
                                Expr::Int { v, .. } => ArraySize::Const(*v as usize),
                                _ => ArraySize::Var(Box::new(e)),
                            }
                        }
                    } else {
                        ArraySize::Const(0)
                    };
                    let _ = self.expect(TokKind::RBracket, "']'");
                    inner_dims.push(arr_size);
                }
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                }
                for sz in inner_dims.into_iter().rev() {
                    ty = Type::Array(Box::new(ty.into()), sz);
                }
                // 括号后的尾随维 (`T (a[4])[5]` 这类极少见形态): 叠在外层。
                let mut outer_dims = Vec::new();
                while self.cur.kind == TokKind::LBracket {
                    self.advance();
                    let arr_size = if self.cur.kind != TokKind::RBracket {
                        let e = self.parse_expr().unwrap_or(Expr::Int {
                            v: 0,
                            span: Span::point("", 0, 0),
                            ty: Type::Int,
                        });
                        if let Ok(v) = crate::const_eval::eval(&e) {
                            ArraySize::Const(v.max(0) as usize)
                        } else {
                            match &e {
                                Expr::Int { v, .. } => ArraySize::Const(*v as usize),
                                _ => ArraySize::Var(Box::new(e)),
                            }
                        }
                    } else {
                        ArraySize::Const(0)
                    };
                    let _ = self.expect(TokKind::RBracket, "']'");
                    outer_dims.push(arr_size);
                }
                for sz in outer_dims.into_iter().rev() {
                    ty = Type::Array(Box::new(ty.into()), sz);
                }
                return (ty, nm);
            }
            self.skip_attributes();
            // 匿名 struct/union 字段后直接接另一个字段的场景：
            //   union { struct {...} ATTRS; struct {...} ATTRS NAME; }  NAME_or_next_field;
            // 如果 spec 是 struct/union 且当前 ident 看起来是类型说明符 (typedef
            // 或关键字), 则它其实是下一个字段的类型，匿名 struct/union 名字为空。
            // 这样可避免下个字段的类型名被当作当前匿名 struct/union 的字段名
            // (内核 struct_group(..., MEMBERS...) 展开丢失尾 `;` 后常出
            // 现这种状态)。
            // 深层嵌套 (3+ 层) 场景: 匿名 struct/union 内嵌匿名 struct/union,
            // 后续字段可能以 __attribute__ 开头 (GCC/内核宏常见模式).
            // __attribute__ 是 Ident 但不是字段名，必须排除。
            //
            // 但这条启发式只能对**匿名**内联定义生效：具名的 `struct mutex regmap_lock;`
            // 里那个标识符毫无疑问是声明符，而 C 的成员命名空间与 typedef 命名空间是
            // 独立的。以前不分这两种情形，于是「成员名恰好等于某个可见 typedef 名」的
            // 字段被当成没有声明符的声明 ⇒ 成员丢名，布局也跟着错：实测最小用例
            // `typedef void (*rl_t)(void*); struct dev { int head; struct mutex rl_t;
            // int after; ... };` 里 gcc 给 size=20/rl=4/after=8，dcc 给 size=32/rl=0
            // (与 head 重叠!)。真树现场：`include/sound/hdaudio.h:93` 的
            // `struct mutex regmap_lock;`（成员名与 `include/linux/regmap.h:257` 的
            // `typedef void (*regmap_lock)(void *)` 同名）⇒ `sound/hda/core/regmap.c` 里
            // 每一处 `guard(mutex)(&codec->regmap_lock)` 报 W1009（共 10 条）。
            let anon_aggregate = match &ty {
                Type::Struct(tag, _, _, _, _) | Type::Union(tag, _, _, _, _) => tag.is_empty(),
                _ => false,
            };
            let nm = if self.cur.kind == TokKind::Ident
                && self.cur.text != "__attribute__"
                && !(anon_aggregate
                    && Self::is_type_specifier_ident(
                        &self.cur.text,
                        &self.typedefs,
                        self.opts.is_c23,
                    )) {
                let n = self.cur.text.clone();
                self.advance();
                n
            } else {
                String::new()
            };
            (ty, nm)
        }
    }

    fn parse_fields(&mut self) -> Vec<Field> {
        let mut fs = vec![];
        while self.cur.kind != TokKind::RBrace && self.cur.kind != TokKind::Eof {
            // GCC/内核宏偶发空字段: struct { int a; ; }
            if self.cur.kind == TokKind::Semi {
                self.advance();
                continue;
            }
            // C11: _Static_assert(expr, msg) 可以作为 struct/union 成员
            // (用于内核的 compile-time 断言). 解析后丢弃, 不影响布局.
            if self.cur.kind == TokKind::Ident && self.cur.text == "_Static_assert" {
                let _ = self.parse_static_assert();
                continue;
            }
            // C23 static_assert 同义
            if self.cur.kind == TokKind::Ident && self.cur.text == "static_assert" {
                let _ = self.parse_static_assert();
                continue;
            }
            let spec = match self.parse_decl_specifiers() {
                Some(t) => t,
                None => {
                    self.advance();
                    continue;
                },
            };
            // 同一声明说明符后可用逗号分隔多个声明符: *next, *prev / a, b
            loop {
                let (mut ty, nm) = self.parse_field_declarator(spec.clone());
                // 字段名后的 vector_size 属性 (如 `double s __attribute__((vector_size(N)))`):
                // 必须在此包装成 Vector 类型, 否则会被随后的 skip_attributes_extract_aligned
                // 当作无关注释丢弃, 使联合/结构体成员退化为标量 (pr67609)。
                ty = self.try_parse_vector_attr(ty);
                // 字段级属性: 提取 aligned 值
                let (field_aligned, field_packed) = self.skip_attributes_extract_aligned();
                // C23 alignas(N) 在 parse_decl_specifiers 中已解析并
                // 存入 self.decl_attrs.alignment. 将其合并到字段对齐值,
                // 取 alignas 与 __attribute__((aligned)) 的较大值.
                let field_aligned = match (field_aligned, self.decl_attrs.alignment.take()) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                };
                let bw = if self.cur.kind == TokKind::Colon {
                    self.advance();
                    // 位域宽度必须是单个表达式，不能含逗号（同类型多个位域: a:8, b:4）
                    // 使用 const_eval::eval 求值常量表达式 (如 `1 << 3`,
                    // `sizeof(int)`, `(8 + 4)` 等), 而非仅匹配字面量整数.
                    if let Some(e) = self.parse_expr_bp(2) {
                        match crate::const_eval::eval(&e) {
                            Ok(v) if v >= 0 => Some(v as u32),
                            Ok(_) => {
                                self.err_here(
                                    "E0012",
                                    "negative bit-field width",
                                    Some("bit-field width must be non-negative"),
                                );
                                None
                            },
                            Err(_) => {
                                // 非整型常量: 尝试浮点截断 (GCC 兼容)
                                match crate::const_eval::eval_full(&e, self.opts.fenv_access) {
                                    Ok(crate::const_eval::ConstValue::Float(f))
                                        if f.as_f64() >= 0.0 =>
                                    {
                                        Some(f.as_f64() as u32)
                                    },
                                    _ => None,
                                }
                            },
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };
                ty = {
                    // 多维数组从内向外结合 (C11 6.7.6.2p4): 与变量声明
                    // 一致, 收集全部维度后反转再逐层包裹.
                    let mut arr_sizes = Vec::new();
                    while self.cur.kind == TokKind::LBracket {
                        self.advance();
                        let arr_size = if self.cur.kind != TokKind::RBracket {
                            let e = self.parse_expr().unwrap_or(Expr::Int {
                                v: 0,
                                span: Span::point("", 0, 0),
                                ty: Type::Int,
                            });
                            if let Ok(v) = crate::const_eval::eval(&e) {
                                ArraySize::Const(v.max(0) as usize)
                            } else {
                                match &e {
                                    Expr::Int { v, .. } => ArraySize::Const(*v as usize),
                                    _ => ArraySize::Var(Box::new(e)),
                                }
                            }
                        } else {
                            ArraySize::Const(0)
                        };
                        let _ = self.expect(TokKind::RBracket, "']'");
                        arr_sizes.push(arr_size);
                    }
                    let mut arr_ty = ty;
                    for sz in arr_sizes.into_iter().rev() {
                        arr_ty = Type::Array(Box::new(arr_ty.into()), sz);
                    }
                    arr_ty
                };
                // 数组/名字后的 __attribute__((aligned(...)/packed)) 等
                // 合并之前提取的 aligned/packed 值
                let (post_aligned, post_packed) = self.skip_attributes_extract_aligned();
                let field_aligned = match post_aligned {
                    Some(a) => Some(a),
                    None => field_aligned,
                };
                let field_packed = field_packed || post_packed;
                // C11 匿名 struct/union 成员: 无字段名时作为匿名成员,
                // 贡献大小并展平字段到父结构。包括:
                //   struct { ... };     — 匿名内联定义 (标签名为空)
                //   struct tag { ... }; — 匿名引用已有标签 (标签名非空)
                // GCC/Clang 均支持两种形式。find_field() 已实现对
                // name 为空的 struct/union 字段做递归穿透查找。
                //
                // 区分:
                //   - 标签名为空 (匿名内联定义): 总是添加
                //   - 字段名非空: 普通命名字段, 添加
                //   - 标签名非空 + 字段名为空 + 类型有字段: 匿名引用已有
                //     完整类型 (如 `struct __filename_head;`), 添加
                //   - 标签名非空 + 字段名为空 + 类型无字段: 纯前向声明
                //     (如 `struct incomplete;`), 不贡献大小, 跳过
                let should_add = match &ty {
                    Type::Struct(tag, fields, _, false, _)
                    | Type::Union(tag, fields, _, false, _) => {
                        tag.is_empty() || !nm.is_empty() || !fields.is_empty()
                    },
                    _ => true, // 非 struct/union 类型总是添加
                };
                if should_add {
                    fs.push(Field {
                        name: nm,
                        ty,
                        offset: 0,
                        bit_width: bw,
                        bit_offset: 0,
                        quals: self.spec_quals.iso_c(),
                        ptr_quals: vec![],
                        field_align: field_aligned,
                        field_packed,
                    });
                }
                if self.cur.kind == TokKind::Comma {
                    self.advance();
                    continue;
                }
                if self.cur.kind == TokKind::Semi {
                    self.advance();
                }
                break;
            }
        }
        fs
    }

    fn parse_enum_body(&mut self) -> Vec<(Ident, Option<i64>)> {
        let mut vs = vec![];
        let mut seen = std::collections::HashSet::new();
        // 隐式递增游标 (enum { A, B } -> A=0, B=1)。None 表示前一个
        // 显式值已是 i64::MAX, 后继隐式值超出 long long 可表示范围。
        let mut nv: Option<i64> = Some(0);
        while self.cur.kind != TokKind::RBrace && self.cur.kind != TokKind::Eof {
            if self.cur.kind == TokKind::Comma {
                self.advance();
                continue;
            }
            let nm = match self.parse_ident() {
                Some(id) => id,
                None => {
                    self.advance();
                    continue;
                },
            };
            if !seen.insert(nm.name.clone()) {
                self.err_here(
                    "E0005",
                    format!("duplicate enum member '{}'", nm.name),
                    Some("each enumerator name must be unique"),
                );
            }
            let val = if self.cur.kind == TokKind::Assign {
                self.advance();
                // 枚举值必须是整型常量表达式，不能含逗号运算符 (A = 0, B 会误吞后续成员)。
                // 引用前面已定义枚举常量/字面量/算术/移位等表达式: Ident 在
                // parse_primary 已替换为 Expr::Int (见 enum_consts 查找), 因此
                // 只需对完整表达式做常量折叠。非整型常量表达式 (如变量引用)
                // 返回 None, 与旧行为一致: 按隐式递增赋值。
                if let Some(e) = self.parse_expr_bp(2) {
                    const_eval::eval(&e).ok().map(|v| v as i64)
                } else {
                    None
                }
            } else {
                None
            };
            // 立即登记: 同一 enum 内后续成员可引用本成员的值
            // (enum { A = 1, B = A + 1 }; 的 B 表达式解析时 A 必须已可查)。
            // 类型先用 Int 占位, 解析完整个 enum 后由调用方统一覆盖为
            // C23 底层类型 (值不受影响)。
            let v = match val {
                Some(v) => v,
                None => match nv {
                    Some(n) => n,
                    None => {
                        // 前一个成员已是 i64::MAX, 隐式值 = 前值 + 1 越界。
                        // GCC 对同样的输入报 "overflow in enumeration values"
                        // (旧实现直接 `v + 1` 溢出 panic)。
                        self.err_here(
                            "E0005",
                            "overflow in enumeration values".to_string(),
                            Some("implicit enumerator value exceeds the range of long long"),
                        );
                        0
                    },
                },
            };
            self.enum_consts.insert(nm.name.clone(), (v, Type::Int));
            nv = v.checked_add(1);
            vs.push((nm, val));
            if self.cur.kind == TokKind::Comma {
                self.advance();
            }
        }
        vs
    }

    fn parse_typedef_name(&mut self) -> Option<Ident> {
        match self.cur.kind {
            TokKind::Ident | TokKind::KwBool => {
                let id = Ident {
                    name: self.cur.text.clone(),
                    span: self.cur.span.clone(),
                };
                self.advance();
                Some(id)
            },
            _ => {
                self.err_here(
                    "E0004",
                    format!("expected identifier, got {:?}", self.cur.kind),
                    Some("identifiers must start with a letter or '_'"),
                );
                None
            },
        }
    }

    fn parse_ident(&mut self) -> Option<Ident> {
        if self.cur.kind != TokKind::Ident {
            self.err_here(
                "E0004",
                format!("expected identifier, got {:?}", self.cur.kind),
                Some("identifiers must start with a letter or '_'"),
            );
            return None;
        }
        let id = Ident {
            name: self.cur.text.clone(),
            span: self.cur.span.clone(),
        };
        self.advance();
        Some(id)
    }

    /// 解析一个或多个链式 designator: .a 或 .a.b.c 或 [0] 或 [0].a.b
    /// 返回单元素 (Field/Index) 或 Chain (多个).
    /// ISO C99 6.7.8/19: chain 顺序应用于子对象定位, 例如
    ///   struct { union { int x; int y; } u; } s = { .u.x = 1 };
    fn parse_designator(&mut self) -> Option<Designator> {
        let mut chain: Vec<Designator> = Vec::new();
        loop {
            if self.cur.kind == TokKind::Dot {
                self.advance();
                let field = self.parse_ident()?;
                chain.push(Designator::Field(field));
            } else if self.cur.kind == TokKind::LBracket {
                self.advance();
                let first = self.parse_expr()?;
                if self.cur.kind == TokKind::Ellipsis {
                    // GNU 数组范围设计符: [first ... last] = value (GCC 扩展)
                    // 范围内所有元素赋同一值。端点必须是常量表达式。
                    self.advance();
                    let last = self.parse_expr()?;
                    if !self.expect(TokKind::RBracket, "']'") {
                        return None;
                    }
                    chain.push(Designator::Range(first, last));
                } else {
                    if !self.expect(TokKind::RBracket, "']'") {
                        return None;
                    }
                    chain.push(Designator::Index(first));
                }
            } else {
                break;
            }
        }
        if chain.is_empty() {
            self.err_here("E0004", "expected designator ('.' or '[')", None);
            return None;
        }
        if chain.len() == 1 {
            Some(chain.into_iter().next().unwrap())
        } else {
            Some(Designator::Chain(chain))
        }
    }

    /// 保存/恢复解析器状态, 用于括号声明符的试探性解析。
    fn save_parse_state(&self) -> (Tok, Tok, usize, u32, u32) {
        (self.cur.clone(), self.peek.clone(), self.lex.pos, self.lex.line, self.lex.col)
    }

    fn restore_parse_state(&mut self, s: &(Tok, Tok, usize, u32, u32)) {
        self.cur = s.0.clone();
        self.peek = s.1.clone();
        self.lex.pos = s.2;
        self.lex.line = s.3;
        self.lex.col = s.4;
    }

    /// 尝试解析括号包裹的声明符组: `( declarator )` 及随后的
    /// `(params)` / `[dims]` 后缀, 支持递归嵌套:
    ///   `void ((*f)(void))`      — 声明符 `(*f)(void)` 整体加括号
    ///   `void ((*f) (void ()))`  — 参数为函数类型 `void ()`
    ///   `void ((g))`             — `((name))` 形式
    /// `ty` 为声明符左侧的基类型。成功返回 (完整类型, 名字);
    /// 无法识别时恢复现场并返回 None, 交回调用方按其他形式处理。
    /// `consume_suffix` 控制是否消费 `(params)` 函数后缀: 参数上下文
    /// 必须消费 (声明符即最终类型); 声明上下文若随后是函数体 `{`,
    /// 需回滚后不消费, 让通用声明路径统一处理函数定义。
    fn try_parse_paren_decl_group(
        &mut self,
        ty: Type,
        consume_suffix: bool,
    ) -> Option<(Type, Option<Ident>)> {
        let sv = self.save_parse_state();
        match self.parse_paren_decl_group_inner(ty, consume_suffix) {
            Some(v) => Some(v),
            None => {
                self.restore_parse_state(&sv);
                None
            },
        }
    }

    fn parse_paren_decl_group_inner(
        &mut self,
        ty: Type,
        consume_suffix: bool,
    ) -> Option<(Type, Option<Ident>)> {
        self.advance(); // (
        self.skip_attributes();
        self.skip_ptr_qualifiers();
        // 收集本层指针: (*name), (**name)
        let mut stars = 0;
        while self.cur.kind == TokKind::Star {
            self.advance();
            stars += 1;
            self.skip_ptr_qualifiers();
        }
        self.skip_attributes();
        // 名字: 直接标识符或更深层的括号声明符
        let (mut cur_ty, name) = if self.cur.kind == TokKind::LParen {
            self.parse_paren_decl_group_inner(ty, consume_suffix)?
        } else if self.cur.kind == TokKind::Ident {
            let id = Ident {
                name: self.cur.text.clone(),
                span: self.cur.span.clone(),
            };
            self.advance();
            (ty, Some(id))
        } else {
            // 抽象声明符 (无名): 不属于括号包裹的命名声明符, 交回上层
            return None;
        };
        for _ in 0..stars {
            cur_ty = Type::Ptr(Box::new(cur_ty.into()));
        }
        // 关闭本层括号
        if !self.expect(TokKind::RParen, "')'") {
            return None;
        }
        self.skip_attributes();
        // 后缀: 函数参数列表 (声明符为函数指针)
        if consume_suffix && self.cur.kind == TokKind::LParen {
            self.advance();
            let params = self.parse_params()?;
            if !self.expect(TokKind::RParen, "')'") {
                return None;
            }
            let func_ty = Type::Func(
                Box::new(cur_ty.into()),
                params.iter().map(|p| p.ty.clone().into()).collect(),
            );
            cur_ty = Type::Ptr(Box::new(func_ty.into()));
        }
        Some((cur_ty, name))
    }

    fn parse_params(&mut self) -> Option<Vec<Param>> {
        let mut ps = vec![];
        self.last_variadic = false;
        if self.cur.kind == TokKind::KwVoid && self.peek.kind == TokKind::RParen {
            self.advance();
            return Some(ps);
        }
        if self.cur.kind == TokKind::RParen {
            return Some(ps);
        }
        if self.cur.kind == TokKind::Ellipsis {
            self.advance();
            self.last_variadic = true;
            return Some(ps);
        }
        // K&R 风格函数: 参数只有标识符, 没有类型 (如 func(a, b, c))
        // 检测: 当前是 Ident 且不是类型起始 (不是 typedef/typeof 等)
        // 且不是已知的 typedef 名 (避免参数名与 typedef 同名时误判)
        if self.cur.kind == TokKind::Ident
            && !self.is_type_start()
            && !self.typedefs.contains_key(&self.cur.text)
        {
            let mut kr_names = vec![];
            while self.cur.kind == TokKind::Ident {
                kr_names.push(self.cur.text.clone());
                self.advance();
                if self.cur.kind == TokKind::Comma {
                    self.advance();
                }
            }
            // 返回特殊标记: 参数名列表, 类型默认为 int
            for name in &kr_names {
                ps.push(Param {
                    ty: Type::Int,
                    name: Some(Ident {
                        name: name.clone(),
                        span: Span::point("", 0, 0),
                    }),
                    span: Span::point("", 0, 0),
                    vla_dim: None,
                    quals: QualifierFlags::NONE,
                    home: None,
                });
            }
            // 设置 is_kr 标志 (通过返回特殊 Param, 后续在 parse_var_or_func 中处理)
            return Some(ps);
        }
        loop {
            // 函数指针参数: ret_type (*name)(params)
            // 由下面 parse_type() 之后的 LParen-Star 检查处理, 不再预测
            // 调用 parse_type (避免词法器位置不可回滚, 导致重复 parse_type
            // 拿到不一样的 token)
            let param_span = self.cur.span.clone();
            let mut ty = self.parse_type()?;
            // 普通路径可能漏掉指针: parse_type 已含 *, 这里再吞一层 qual
            self.skip_ptr_qualifiers();
            // 形参声明说明符上的限定符，必须在下面任何递归 parse_type()/parse_params() 之前
            // 取走：`spec_quals`/`decl_quals` 是 parser 的**滚动状态**，函数指针参数的内层
            // 声明会把它们覆盖成内层的那些。
            //
            // 为什么以前不需要它：那六个 `Param { ... }` 构造点全部硬写 `quals:
            // QualifierFlags::NONE`，于是 `void f(volatile int n)` 的 volatile 在离开语法
            // 分析时就丢了 —— 而四个消费者（`opt.rs::func_refs_volatile`、`ast_gvn.rs:310`、
            // `loop_opt.rs:234`、`ssa/build.rs` 的 `param_quals`）一直在读这个恒为空的字段，
            // 是一条**空判据**。产物今天没错过，只是因为「没有家 ⇒ 每次都从栈槽读」恰好
            // 挡住了复用；一旦把形参交给寄存器（`DCC_HOME_PARAMS`）它就会真的违反语义。
            let param_spec_quals = self.spec_quals;
            let param_decl_quals = self.decl_quals;
            // 嵌套函数指针参数: char *(*pfn)(const char *)
            // 也处理: ret (__attribute__((...)) *name)(params)
            let mut is_nested_fptr = false;
            let mut is_paren_param_decl = false;
            // 函数指针数组参数 `(*name [sizes])` 收集到的名字维度,
            // 在指针链构造完成后应用 (见下方 is_nested_fptr 分支尾部)。
            let mut name_arr_dims: Vec<ArraySize> = Vec::new();
            if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Star {
                is_nested_fptr = true;
            } else if self.cur.kind == TokKind::LParen
                && self.peek.kind == TokKind::Ident
                && self.peek.text == "__attribute__"
            {
                // 探测: 跳过属性后是 * (函数指针) 还是类型 (括号包参数声明)
                let sv_cur = self.cur.clone();
                let sv_peek = self.peek.clone();
                let sv_pos = self.lex.pos;
                let sv_line = self.lex.line;
                let sv_col = self.lex.col;
                self.advance(); // (
                self.skip_attributes();
                if self.cur.kind == TokKind::Star {
                    is_nested_fptr = true;
                } else if self.is_type_start() {
                    is_paren_param_decl = true;
                }
                self.cur = sv_cur;
                self.peek = sv_peek;
                self.lex.pos = sv_pos;
                self.lex.line = sv_line;
                self.lex.col = sv_col;
            }
            if is_nested_fptr {
                self.advance(); // (
                self.skip_attributes(); // 跳过 __attribute__((...))
                                        // 支持多级指针: (*name), (**name), (***name) 等
                let mut ptr_depth = 0;
                while self.cur.kind == TokKind::Star {
                    self.advance(); // *
                    ptr_depth += 1;
                    while matches!(
                        self.cur.kind,
                        TokKind::KwConst | TokKind::KwVolatile | TokKind::KwRestrict
                    ) {
                        self.advance();
                    }
                }
                if ptr_depth == 0 {
                    ptr_depth = 1; // 至少一级指针
                }
                let nm = if self.cur.kind == TokKind::Ident {
                    let id = Ident {
                        name: self.cur.text.clone(),
                        span: self.cur.span.clone(),
                    };
                    self.advance();
                    Some(id)
                } else if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Ident {
                    // 括号包名字: (* const (name)(params)) 中的 (name)
                    self.advance(); // (
                    let id = Ident {
                        name: self.cur.text.clone(),
                        span: self.cur.span.clone(),
                    };
                    self.advance(); // name
                    self.expect(TokKind::RParen, "')'");
                    Some(id)
                } else {
                    None
                };
                self.skip_attributes();
                // 函数指针数组参数: `void (*p1 []) (int, int)` — 数组后缀
                // **先**作用于名字 (p1 是"函数指针的数组"), 之后外层
                // `(params)` 才作用于被指向类型 (C 声明符从内向外结合)。
                // 此前这里只认 `(`/`)`, 遇到 `[` 直接 E0001 拒解析 (pr90553)。
                // 「是不是数组」由 `name_arr_dims` 是否为空表达（包裹数组后缀的那一步就按它判），
                // 不另设冗余标志位：旧写法那个 `name_is_array` 只写不读，已删。
                if self.cur.kind == TokKind::LBracket {
                    // 先按原名收集维度; 真正的类型包裹推迟到指针链构造
                    // 完成后进行 (数组后缀不属于被指向类型)。
                    let mut dims = Vec::new();
                    while self.cur.kind == TokKind::LBracket {
                        self.advance();
                        let sz = if self.cur.kind != TokKind::RBracket {
                            let e = self.parse_expr()?;
                            if let Ok(v) = crate::const_eval::eval(&e) {
                                ArraySize::Const(v.max(0) as usize)
                            } else {
                                match &e {
                                    Expr::Int { v, .. } => ArraySize::Const(*v as usize),
                                    _ => ArraySize::Var(Box::new(e)),
                                }
                            }
                        } else {
                            ArraySize::Const(0)
                        };
                        self.expect(TokKind::RBracket, "']'");
                        dims.push(sz);
                    }
                    name_arr_dims = dims;
                }
                // 括号包名字后可能有函数参数列表 (在关闭外层 ) 之前)
                // 如 (* const (funcp)(time_t)) 中的 (time_t)
                if self.cur.kind == TokKind::LParen && nm.is_some() {
                    self.advance();
                    let inner_params = self.parse_params()?;
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    let func_ty = Type::Func(
                        Box::new(ty.into()),
                        inner_params.iter().map(|p| p.ty.clone().into()).collect(),
                    );
                    let mut wrapped: Type = func_ty;
                    for _ in 0..ptr_depth {
                        wrapped = Type::Ptr(Box::new(wrapped.into()));
                    }
                    ty = wrapped;
                }
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                if self.cur.kind == TokKind::LParen {
                    self.advance();
                    let inner_params = self.parse_params()?;
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    let func_ty = Type::Func(
                        Box::new(ty.into()),
                        inner_params.iter().map(|p| p.ty.clone().into()).collect(),
                    );
                    // 按指针深度包裹: (**name)(params) -> Ptr(Ptr(Func(...)))
                    let mut wrapped: Type = func_ty;
                    for _ in 0..ptr_depth {
                        wrapped = Type::Ptr(Box::new(wrapped.into()));
                    }
                    ty = wrapped;
                } else if self.cur.kind == TokKind::LBracket {
                    // 指向数组的指针: `int (*pa)[3]` 是 Ptr(Array(Int,3)) ——
                    // 「指向 3 个 int 的数组的指针」，不是「3 个 int* 的数组」。
                    // 结合顺序必须与函数指针分支相反：数组后缀**先**作用于基类型，
                    // 再由内向外包 ptr_depth 层指针。
                    //
                    // 旧写法先包指针、再对指针类型加数组后缀，得到
                    // Array(Ptr(Int),3)：实测 sizeof(int (*pa)[3]) 返 24（= 3*8）
                    // 而 gcc 返 8；sizeof(*pa) 返 4 而 gcc 返 12；`pa[1][0] = 77`
                    // 写到了错误的偏移（调用方的 a[3] 保持 3）。于是
                    // `pa[i][j]` / `(*pa)[i]` 在 **-O0 就静默错值**，因为错的是类型
                    // 而不是某个优化 pass。局部变量路径是对的（对比 4146 行附近：
                    // 那里就是先加后缀再包指针），只有形参这条分支反了。
                    let arr_ty = self.parse_array_suffix(ty);
                    let mut wrapped: Type = arr_ty;
                    for _ in 0..ptr_depth {
                        wrapped = Type::Ptr(Box::new(wrapped.into()));
                    }
                    ty = wrapped;
                } else {
                    // 无后续 (params): 只是多级指针, 不是函数指针
                    let mut wrapped: Type = ty;
                    for _ in 0..ptr_depth {
                        wrapped = Type::Ptr(Box::new(wrapped.into()));
                    }
                    ty = wrapped;
                }
                // 应用名字上的数组维度 (函数指针数组参数):
                // `void (*p1 [])(int, int)` → Array(Ptr(Func(void,int,int)), 0)。
                // 参数按 C11 6.7.6.3p7 调整: 数组退化为指针, 即
                // Ptr(Ptr(Func(...))) —— 与 `void (**p1)(int, int)` 等价。
                if !name_arr_dims.is_empty() {
                    for sz in name_arr_dims.into_iter().rev() {
                        ty = Type::Array(Box::new(ty.into()), sz);
                    }
                    ty = match ty {
                        Type::Array(e, _) => Type::Ptr(e),
                        o => o,
                    };
                }
                // 函数指针参数后的属性: 如 `int (*cb)(params) ATTRIBUTE_UNUSED`
                self.skip_attributes();
                ps.push(Param {
                    ty,
                    name: nm,
                    span: param_span,
                    vla_dim: None,
                    quals: QualifierFlags::NONE,
                    home: None,
                });
                if self.cur.kind == TokKind::Comma {
                    self.advance();
                    if self.cur.kind == TokKind::Ellipsis {
                        self.advance();
                        self.last_variadic = true;
                        break;
                    }
                    continue;
                }
                if self.cur.kind == TokKind::Ellipsis {
                    self.advance();
                    self.last_variadic = true;
                }
                break;
            }
            // 括号包参数声明: `type (__attribute__((...)) type name)`
            // GCC 允许在参数声明外加括号, 如 int (__attribute__((__mode__(__SI__))) int foo)
            if is_paren_param_decl {
                self.advance(); // (
                self.skip_attributes(); // 跳过 __attribute__((...))
                                        // 重新解析内部类型 (覆盖外层类型)
                if let Some(inner_ty) = self.parse_type() {
                    ty = inner_ty;
                }
                self.skip_ptr_qualifiers();
                // 解析参数名
                let nm = if self.cur.kind == TokKind::Ident {
                    let id = Ident {
                        name: self.cur.text.clone(),
                        span: self.cur.span.clone(),
                    };
                    self.advance();
                    Some(id)
                } else {
                    None
                };
                self.skip_attributes();
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                ps.push(Param {
                    ty,
                    name: nm,
                    span: param_span,
                    vla_dim: None,
                    quals: QualifierFlags::NONE,
                    home: None,
                });
                if self.cur.kind == TokKind::Comma {
                    self.advance();
                    if self.cur.kind == TokKind::Ellipsis {
                        self.advance();
                        self.last_variadic = true;
                        break;
                    }
                    continue;
                }
                if self.cur.kind == TokKind::Ellipsis {
                    self.advance();
                    self.last_variadic = true;
                }
                break;
            }
            // 内核宏 DECL_BUCKET_PARAMS 等使用 `size_t (name)` 在类型与参数名之间
            // 加括号, 避免被预处理时替换为多 token 表达式. dcc 在 parse_type 之前
            // 已经吞掉外层 __attribute__ 等, 但参数声明处的括号需要单独处理.
            // 另一种情形: GNU 允许 `int (name)` 作为 `int name` 的语法变体
            // (`(name)` 是 GNU/C11 允许的 declarator 形式).
            if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Ident {
                self.advance(); // (
                let id = Ident {
                    name: self.cur.text.clone(),
                    span: self.cur.span.clone(),
                };
                self.advance(); // ident
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                }
                // `void (cb)(struct inode *)`: 括号参数名后跟参数列表
                // 等价于函数指针 `void (*cb)(struct inode *)`
                if self.cur.kind == TokKind::LParen {
                    self.advance(); // (
                    let inner_params = self.parse_params()?;
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    let func_ty = Type::Func(
                        Box::new(ty.into()),
                        inner_params.iter().map(|p| p.ty.clone().into()).collect(),
                    );
                    ty = Type::Ptr(Box::new(func_ty.into()));
                }
                ps.push(Param {
                    ty,
                    name: Some(id),
                    span: param_span,
                    vla_dim: None,
                    quals: QualifierFlags::NONE,
                    home: None,
                });
                if self.cur.kind == TokKind::Comma {
                    self.advance();
                    if self.cur.kind == TokKind::Ellipsis {
                        self.advance();
                        self.last_variadic = true;
                        break;
                    }
                    continue;
                }
                if self.cur.kind == TokKind::Ellipsis {
                    self.advance();
                    self.last_variadic = true;
                }
                break;
            }
            // 括号包裹的声明符组: `void ((*f)(void))`, `void ((g))`,
            // `void ((*f) (void ()))` 等 — 整个声明符 (可嵌套) 被外层
            // 括号包住, 前面的 LParen-Star / LParen-Ident 探测均不命中
            // (peek 是 LParen), 需递归解析括号声明符组。
            if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::LParen {
                if let Some((pty, pname)) = self.try_parse_paren_decl_group(ty.clone(), true) {
                    ps.push(Param {
                        ty: pty,
                        name: pname,
                        span: param_span,
                        vla_dim: None,
                        quals: QualifierFlags::NONE,
                        home: None,
                    });
                    if self.cur.kind == TokKind::Comma {
                        self.advance();
                        if self.cur.kind == TokKind::Ellipsis {
                            self.advance();
                            self.last_variadic = true;
                            break;
                        }
                        continue;
                    }
                    if self.cur.kind == TokKind::Ellipsis {
                        self.advance();
                        self.last_variadic = true;
                    }
                    break;
                }
            }
            let nm = if self.cur.kind == TokKind::Ident {
                let id = Ident {
                    name: self.cur.text.clone(),
                    span: self.cur.span.clone(),
                };
                self.advance();
                Some(id)
            } else {
                None
            };
            // C89 函数类型参数: `int getfrag(void *from, char *to, ...)`
            // 声明为函数类型的参数按 C11 6.7.6.3p8 调整为指向函数的指针.
            // 无名形式 (抽象函数类型参数 `void ()`) 同样适用: 921215-1 等
            // 函数指针参数声明的内层类型会用到。
            if self.cur.kind == TokKind::LParen {
                self.advance();
                let inner_params = self.parse_params()?;
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                ty = Type::Ptr(Box::new(
                    Type::Func(
                        Box::new(ty.into()),
                        inner_params.iter().map(|p| p.ty.clone().into()).collect(),
                    )
                    .into(),
                ));
            }
            // 参数名后的 __attribute__((unused)) 等
            self.skip_attributes();
            // 最外层 (首个) 数组维度为运行时表达式时记录: 退化成指针后
            // 该维度被丢弃, 但其副作用 (如 i++) 需在函数入口求值
            // (C11 6.9.1p10)。声明在此处 (LBracket 分支外) 以供 Param 构造读取
            let mut outermost_vla_dim: Option<Box<Expr>> = None;
            if self.cur.kind == TokKind::LBracket {
                // 多维数组参数按 C11 6.7.6.2p4 从内向外结合: `int a[][3]`
                // 是"未知行数的 int[3]", 收集维度后反转包裹. 参数退化时只
                // 剥最外层 (int a[][3] → int (*a)[3]), 内层数组结构必须
                // 保留, 因此维度顺序与声明处保持一致.
                let mut arr_sizes = Vec::new();
                while self.cur.kind == TokKind::LBracket {
                    self.advance();
                    // 跳过 C99 数组参数限定符: [restrict] / [static N] / [const]
                    while matches!(
                        self.cur.kind,
                        TokKind::KwConst
                            | TokKind::KwVolatile
                            | TokKind::KwRestrict
                            | TokKind::KwStatic
                    ) || (self.cur.kind == TokKind::Ident
                        && matches!(
                            self.cur.text.as_str(),
                            "__restrict__" | "__restrict" | "__const__" | "__volatile__"
                        ))
                    {
                        self.advance();
                    }
                    let arr_size = if self.cur.kind != TokKind::RBracket {
                        let e = self.parse_expr()?;
                        // 整型常量表达式按标准折叠为编译期常量, 否则保留为 VLA
                        if let Ok(v) = crate::const_eval::eval(&e) {
                            ArraySize::Const(v.max(0) as usize)
                        } else {
                            match &e {
                                Expr::Int { v, .. } => ArraySize::Const(*v as usize),
                                _ => ArraySize::Var(Box::new(e)),
                            }
                        }
                    } else {
                        ArraySize::Const(0)
                    };
                    if !self.expect(TokKind::RBracket, "']'") {
                        return None;
                    }
                    if arr_sizes.is_empty() {
                        if let ArraySize::Var(se) = &arr_size {
                            outermost_vla_dim = Some(se.clone());
                        }
                    }
                    arr_sizes.push(arr_size);
                }
                for sz in arr_sizes.into_iter().rev() {
                    ty = Type::Array(Box::new(ty.into()), sz);
                }
            }
            // 数组后缀后的属性: char *argv[] __attribute__((unused))
            self.skip_attributes();
            let ty = match ty {
                // 数组参数退化为指针: 包括显式数组后缀 (int arr[]) 和
                // 类型本身就是数组的 typedef (如 va_list = __va_list_tag[1])
                Type::Array(e, _) => Type::Ptr(e),
                o => o,
            };
            // 与局部变量同一口径（见 4925 行那段）：指针型的 `spec_quals` 属于**所指
            // 对象**而不是指针本身，只取 `*` 之后的 `decl_quals`。数组参数已在上面
            // 退化成 `Ptr`，所以 `volatile int a[]` 在这里正确地得到 NONE（volatile
            // 属于元素，不属于退化后的指针）。
            let param_quals = if matches!(ty, Type::Ptr(_)) {
                param_decl_quals
            } else {
                param_spec_quals | param_decl_quals
            };
            ps.push(Param {
                ty,
                name: nm,
                span: self.cur.span.clone(),
                quals: param_quals,
                vla_dim: outermost_vla_dim.take(),
                home: None,
            });
            if self.cur.kind == TokKind::Comma {
                self.advance();
                if self.cur.kind == TokKind::Ellipsis {
                    self.advance();
                    self.last_variadic = true;
                    break;
                }
                continue;
            }
            if self.cur.kind == TokKind::Ellipsis {
                self.advance();
                self.last_variadic = true;
            }
            break;
        }
        Some(ps)
    }

    fn parse_block(&mut self) -> Block {
        let mut items = vec![];
        // 当前块的遮蔽重命名映射: 原名 -> 新名
        // 仅在本块有效，不进入嵌套块 (嵌套块自行处理)
        let mut shadow_map: Vec<(String, String)> = vec![];
        loop {
            if self.cur.kind == TokKind::RBrace || self.cur.kind == TokKind::Eof {
                break;
            }
            // Duff's device: 在 switch 体内, case/default 可能出现在嵌套块中.
            // parse_block 在此中断, 让 parse_cases 处理 case 标签.
            if self.in_switch_depth > 0
                && matches!(self.cur.kind, TokKind::KwCase | TokKind::KwDefault)
            {
                self.block_ended_with_case = true;
                // 块因 case/default 提前终止: 保存本块已建立的遮蔽改名映射,
                // 使 parse_cases 后续收集的、词法上仍在同一块内的 case 体和
                // 块内共享 label 继续按本块作用域解析, 直到匹配的 '}' 被消费。
                self.duff_shadow_stack.push(std::mem::take(&mut shadow_map));
                break;
            }
            // C23 [[attributes]]: 在块级作用域出现，静默跳过
            if self.cur.kind == TokKind::LBracket && self.peek.kind == TokKind::LBracket {
                self.parse_std_attributes();
            }
            if self.cur.kind == TokKind::Ident && self.cur.text == "_Static_assert" {
                let _ = self.parse_static_assert();
            // MSVC 扩展 __pragma: 块级作用域内也接受 (无操作)
            } else if self.cur.kind == TokKind::Ident && self.cur.text == "__pragma" {
                self.advance();
                if self.cur.kind == TokKind::LParen {
                    self.advance();
                    let mut depth = 1i32;
                    while depth > 0 && self.cur.kind != TokKind::Eof {
                        if self.cur.kind == TokKind::LParen {
                            depth += 1;
                        } else if self.cur.kind == TokKind::RParen {
                            depth -= 1;
                        }
                        self.advance();
                    }
                }
            } else if self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
                let is_stmt = self.is_attribute_stmt();
                if is_stmt {
                    // __attribute__((...)) 作为独立语句 (如 ATTRIBUTE_FALLTHROUGH)
                    match self.parse_stmt() {
                        Some(s) => items.push(BlockItem::Stmt(s)),
                        None => {
                            self.advance();
                        },
                    }
                } else if self.is_decl_start() {
                    match self.parse_decl() {
                        Some(ds) => {
                            for d in ds {
                                let (d, new_mapping) = if self.in_function {
                                    self.rename_shadow_var(d)
                                } else {
                                    (d, None)
                                };
                                let mut d = d;
                                if !shadow_map.is_empty() {
                                    Self::apply_shadow_map_decl(&mut d, &shadow_map);
                                }
                                if let Some((old, new)) = new_mapping {
                                    shadow_map.push((old, new));
                                }
                                self.hoist_block_extern(&d);
                                items.push(BlockItem::Decl(d));
                            }
                        },
                        None => {
                            self.advance();
                        },
                    }
                } else {
                    // fallback: treat as statement
                    match self.parse_stmt() {
                        Some(s) => items.push(BlockItem::Stmt(s)),
                        None => {
                            self.advance();
                        },
                    }
                }
            } else if self.is_decl_start() {
                match self.parse_decl() {
                    Some(ds) => {
                        for d in ds {
                            let (d, new_mapping) = if self.in_function {
                                self.rename_shadow_var(d)
                            } else {
                                (d, None)
                            };
                            let mut d = d;
                            if !shadow_map.is_empty() {
                                Self::apply_shadow_map_decl(&mut d, &shadow_map);
                            }
                            if let Some((old, new)) = new_mapping {
                                shadow_map.push((old, new));
                            }
                            self.hoist_block_extern(&d);
                            items.push(BlockItem::Decl(d));
                        }
                    },
                    None => {
                        self.advance();
                    },
                }
            } else {
                match self.parse_stmt() {
                    Some(mut s) => {
                        if !shadow_map.is_empty() {
                            Self::apply_shadow_map_stmt(&mut s, &shadow_map);
                        }
                        items.push(BlockItem::Stmt(s));
                    },
                    None => {
                        self.advance();
                    },
                }
            }
        }
        Block {
            items,
            span: self.cur.span.clone(),
        }
    }

    /// 嵌套块遮蔽重命名: 如果变量名在外层作用域已存在,
    /// 生成唯一内部名。返回 (可能重命名后的声明, 新增映射)。
    fn rename_shadow_var(&mut self, decl: Decl) -> (Decl, Option<(String, String)>) {
        if let Decl::Var(ref v) = decl {
            // extern 声明引用全局符号, 不创建新的局部变量, 不参与遮蔽重命名
            if v.is_extern {
                return (decl, None);
            }
            let name = &v.name.name;
            // 检查名字是否在外层作用域或全局作用域中存在 (即被遮蔽)
            // 非嵌套函数时 globals 未加载到 locals, 需额外检查 self.globals
            // 以确保遮蔽全局变量的局部变量被正确重命名
            let shadowed = self.locals.exists_in_outer_scopes(name)
                || self.globals.contains_key(name.as_str())
                // 语句表达式内一律取唯一名 (见 force_unique_locals)。内核
                // `runtime_const_ptr(dentry_hashtable) + runtime_const_shift_right_32(...)`
                // 里的两个 `__ret` 是通用形状：基址被 shift 结果覆盖后
                // `d_hash` 返回 `index + 8*index`，`__d_lookup` 解引用崩溃。
                // static 局部不占帧槽（按名字绑全局数据段），保持原名。
                || (self.force_unique_locals > 0 && !v.is_static);
            return self.rename_shadow_var_if(decl, shadowed);
        }
        (decl, None)
    }

    /// 判据由调用方给：块内声明查外层作用域；for-init 声明与块内变量**同层**，
    /// 必须在 `parse_decl` **之前**快照名字集（`parse_decl` 已把声明自身插进
    /// locals，事后查 `contains_key` 恒真）。判据为真时改名并返回映射。
    fn rename_shadow_var_if(
        &mut self,
        decl: Decl,
        shadowed: bool,
    ) -> (Decl, Option<(String, String)>) {
        if !shadowed {
            return (decl, None);
        }
        if let Decl::Var(ref v) = decl {
            if v.is_extern {
                return (decl, None);
            }
            let name = &v.name.name;
            // 生成唯一名
            let new_name = format!("{}__dcc_shadow_{}", name, self.shadow_counter);
            self.shadow_counter += 1;
            let old_name = name.clone();
            // 更新当前声明的名称
            let mut v = v.clone();
            v.name.name = new_name.clone();
            // C11 6.2.1p7：声明符的名字在它自己的初始化式里**已经可见**。外层没有同名
            // 绑定时，初始化式里对原名的裸引用指的就是本变量自己 —— 内核 paravirt 的
            // `PVOP_CALL_ARGS`（`unsigned long __edi = __edi, __esi = __esi, …`）是最常见
            // 一处。不跟着改名，这些引用会以「自由标识符」身份活到帧规划，被
            // `collect_free_idents` 当成没声明的对象收进变量区：实测 `irqentry_exit`
            // 与 `__schedule` 各多出 `__edi/__esi/__edx/__ecx/__eax` 五格（40B），且
            // 这五格与真正的影子槽（`__edi__dcc_shadow_*`）重复计费。
            //
            // 判据严格收窄到「外层确实没有这个名字」：外层有时（`{ int x = x; }`
            // 遮蔽外层 x）保持原名解析，与既有行为一致。
            let outer_has_old = self.locals.exists_in_outer_scopes(&old_name)
                || self.globals.contains_key(old_name.as_str());
            if !outer_has_old {
                let mut d = Decl::Var(v.clone());
                Self::apply_shadow_map_decl(&mut d, &[(old_name.clone(), new_name.clone())]);
                if let Decl::Var(nv) = d {
                    v = nv;
                }
            }
            // 添加新名到 self.locals (保留旧名, 以便 lookup 不报警告)
            // shadow_map 会负责重命名后续引用
            self.locals.insert(new_name.clone(), v.ty.clone());
            return (Decl::Var(v), Some((old_name, new_name)));
        }
        (decl, None)
    }

    /// 汇总当前所有仍打开的 Duff 块的遮蔽改名映射。
    /// 内层 (栈顶) 优先: 同名时内层块的映射覆盖外层, 与作用域遮蔽顺序一致。
    fn active_duff_map(&self) -> Vec<(String, String)> {
        let mut merged: Vec<(String, String)> = Vec::new();
        for frame in &self.duff_shadow_stack {
            for (old, new) in frame {
                if let Some(slot) = merged.iter_mut().find(|(o, _)| o == old) {
                    slot.1 = new.clone();
                } else {
                    merged.push((old.clone(), new.clone()));
                }
            }
        }
        merged
    }

    /// 应用遮蔽映射到声明 (重命名初始化表达式中的引用)
    fn apply_shadow_map_decl(decl: &mut Decl, map: &[(String, String)]) {
        if let Decl::Var(v) = decl {
            if let Some(init) = &mut v.init {
                Self::apply_shadow_map_expr(init, map);
            }
        }
    }

    /// 收集块内声明的所有变量名 (含 extern, 不含 static local 全局定义).
    /// 用于在向内层块传播 shadow_map 时过滤掉被本块遮蔽的映射.
    fn collect_block_declared_names(items: &[BlockItem]) -> std::collections::HashSet<String> {
        let mut names = std::collections::HashSet::new();
        for item in items {
            match item {
                BlockItem::Decl(Decl::Var(v)) => {
                    // extern 声明也会遮蔽外层同名变量 (引用全局而非外层 local)
                    names.insert(v.name.name.clone());
                },
                BlockItem::Decl(Decl::StructDef(sd)) => {
                    names.insert(sd.name.name.clone());
                },
                BlockItem::Decl(Decl::UnionDef(ud)) => {
                    names.insert(ud.name.name.clone());
                },
                BlockItem::Decl(Decl::EnumDef(ed)) => {
                    names.insert(ed.name.name.clone());
                },
                BlockItem::Stmt(stmt) => {
                    // 递归进入嵌套语句 (块、循环、if 等) 收集声明
                    names.extend(Self::collect_stmt_declared_names(stmt));
                },
                _ => {},
            }
        }
        names
    }

    fn collect_stmt_declared_names(stmt: &Stmt) -> std::collections::HashSet<String> {
        let mut names = std::collections::HashSet::new();
        match stmt {
            Stmt::Block { b, .. } => {
                names.extend(Self::collect_block_declared_names(&b.items));
            },
            Stmt::If { then_, else_, .. } => {
                names.extend(Self::collect_stmt_declared_names(then_));
                if let Some(e) = else_ {
                    names.extend(Self::collect_stmt_declared_names(e));
                }
            },
            Stmt::While { body, .. } | Stmt::Do { body, .. } => {
                names.extend(Self::collect_stmt_declared_names(body));
            },
            Stmt::For { init, body, .. } => {
                if let Some(s) = init {
                    names.extend(Self::collect_stmt_declared_names(s));
                }
                names.extend(Self::collect_stmt_declared_names(body));
            },
            Stmt::Switch { cases, .. } => {
                for case in cases {
                    names.extend(Self::collect_block_declared_names(&case.body.items));
                }
            },
            Stmt::Label { stmt, .. } => {
                names.extend(Self::collect_stmt_declared_names(stmt));
            },
            _ => {},
        }
        names
    }

    /// 应用遮蔽映射到语句
    fn apply_shadow_map_stmt(stmt: &mut Stmt, map: &[(String, String)]) {
        match stmt {
            Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. } => {
                Self::apply_shadow_map_expr(e, map);
            },
            Stmt::Block { b, .. } => {
                // 嵌套块的 parse_block 有独立的 shadow_map (从空开始),
                // 不会继承外层 shadow_map. 因此必须在此显式传播.
                // 但本块可能声明了同名变量 (含 extern), 这些声明会遮蔽
                // 外层变量 — 必须过滤掉被本块遮蔽的映射, 否则会错误地
                // 把 extern 声明/引用也重命名为外层 shadow 名.
                let local_names = Self::collect_block_declared_names(&b.items);
                let filtered_map: Vec<(String, String)> = map
                    .iter()
                    .filter(|(old, _)| !local_names.contains(old))
                    .cloned()
                    .collect();
                for item in &mut b.items {
                    match item {
                        BlockItem::Stmt(s) => Self::apply_shadow_map_stmt(s, &filtered_map),
                        BlockItem::Decl(d) => Self::apply_shadow_map_decl(d, &filtered_map),
                    }
                }
            },
            Stmt::If {
                cond, then_, else_, ..
            } => {
                Self::apply_shadow_map_expr(cond, map);
                Self::apply_shadow_map_stmt(then_, map);
                if let Some(e) = else_ {
                    Self::apply_shadow_map_stmt(e, map);
                }
            },
            Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
                Self::apply_shadow_map_expr(cond, map);
                Self::apply_shadow_map_stmt(body, map);
            },
            Stmt::For {
                init,
                cond,
                step,
                body,
                ..
            } => {
                if let Some(s) = init {
                    Self::apply_shadow_map_stmt(s, map);
                }
                if let Some(e) = cond {
                    Self::apply_shadow_map_expr(e, map);
                }
                if let Some(e) = step {
                    Self::apply_shadow_map_expr(e, map);
                }
                Self::apply_shadow_map_stmt(body, map);
            },
            Stmt::Switch { expr, cases, .. } => {
                Self::apply_shadow_map_expr(expr, map);
                for case in cases {
                    let local_names = Self::collect_block_declared_names(&case.body.items);
                    let filtered_map: Vec<(String, String)> = map
                        .iter()
                        .filter(|(old, _)| !local_names.contains(old))
                        .cloned()
                        .collect();
                    for item in &mut case.body.items {
                        match item {
                            BlockItem::Stmt(s) => Self::apply_shadow_map_stmt(s, &filtered_map),
                            BlockItem::Decl(d) => Self::apply_shadow_map_decl(d, &filtered_map),
                        }
                    }
                }
            },
            Stmt::Goto { .. }
            | Stmt::Continue { .. }
            | Stmt::Break { .. }
            | Stmt::Return { val: None, .. } => {},
            // asm goto 的操作数也是表达式，同样可能引用本作用域（尤其语句表达式内由
            // `force_unique_locals` 改名的）局部。漏掉这一臂，旧名会以自由标识符身份
            // 活到帧规划，被 `collect_free_idents` 收进变量区、分到一个从不写入的槽
            // ——实测 `futex_get_value_locked` 从 `-0x98(%r13)` 读用户指针，每次取用户
            // 内存都 fault 进慢路径，proc-maps-race 在 #115 上 3/3 超时。
            Stmt::AsmGoto {
                outputs, inputs, ..
            } => {
                for o in outputs {
                    Self::apply_shadow_map_expr(o, map);
                }
                for i in inputs {
                    Self::apply_shadow_map_expr(i, map);
                }
            },
            Stmt::GotoIndirect { expr, .. } => Self::apply_shadow_map_expr(expr, map),
            Stmt::Label { stmt, .. } => {
                Self::apply_shadow_map_stmt(stmt, map);
            },
            _ => {},
        }
    }

    /// 应用遮蔽映射到表达式 (重命名 Expr::Ident 引用)
    fn apply_shadow_map_expr(expr: &mut Expr, map: &[(String, String)]) {
        match expr {
            Expr::Ident { name, .. } => {
                for (old, new) in map {
                    if name.name == *old {
                        name.name = new.clone();
                        break;
                    }
                }
            },
            Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
                Self::apply_shadow_map_expr(l, map);
                Self::apply_shadow_map_expr(r, map);
            },
            Expr::Call { callee, args, .. } => {
                Self::apply_shadow_map_expr(callee, map);
                for arg in args {
                    Self::apply_shadow_map_expr(arg, map);
                }
            },
            Expr::Unary { e, .. }
            | Expr::PreInc { e, .. }
            | Expr::PreDec { e, .. }
            | Expr::PostInc { e, .. }
            | Expr::PostDec { e, .. } => {
                Self::apply_shadow_map_expr(e, map);
            },
            Expr::Cast { e, .. } | Expr::SizeofExpr { e, .. } | Expr::AlignofExpr { e, .. } => {
                Self::apply_shadow_map_expr(e, map);
            },
            Expr::Deref { e, .. } | Expr::AddrOf { e, .. } => {
                Self::apply_shadow_map_expr(e, map);
            },
            Expr::Index { arr, idx, .. } => {
                Self::apply_shadow_map_expr(arr, map);
                Self::apply_shadow_map_expr(idx, map);
            },
            Expr::Member { expr, .. } => {
                Self::apply_shadow_map_expr(expr, map);
            },
            Expr::Cond {
                cond, then_, else_, ..
            } => {
                Self::apply_shadow_map_expr(cond, map);
                Self::apply_shadow_map_expr(then_, map);
                Self::apply_shadow_map_expr(else_, map);
            },
            Expr::InitList { inits, .. } => {
                for init in inits {
                    match init {
                        InitItem::Expr(e) => Self::apply_shadow_map_expr(e, map),
                        InitItem::Designated {
                            value, designator, ..
                        } => {
                            Self::apply_shadow_map_expr(value, map);
                            // Also handle index expressions in designators
                            Self::apply_shadow_map_designator(designator, map);
                        },
                    }
                }
            },
            Expr::StmtExpr { block, .. } => {
                for item in &mut block.items {
                    match item {
                        BlockItem::Stmt(s) => Self::apply_shadow_map_stmt(s, map),
                        BlockItem::Decl(d) => Self::apply_shadow_map_decl(d, map),
                    }
                }
            },
            Expr::VaArg { ap, .. } => {
                Self::apply_shadow_map_expr(ap, map);
            },
            Expr::AsmExpr {
                outputs, inputs, ..
            } => {
                for o in outputs {
                    Self::apply_shadow_map_expr(o, map);
                }
                for i in inputs {
                    Self::apply_shadow_map_expr(i, map);
                }
            },
            Expr::Real { e, .. } | Expr::Imag { e, .. } => {
                Self::apply_shadow_map_expr(e, map);
            },
            Expr::CompoundLit { inits, .. } => {
                for init in inits {
                    match init {
                        InitItem::Expr(e) => Self::apply_shadow_map_expr(e, map),
                        InitItem::Designated { value, .. } => {
                            Self::apply_shadow_map_expr(value, map);
                        },
                    }
                }
            },
            _ => {},
        }
    }

    /// 应用遮蔽映射到设计符中的索引表达式
    fn apply_shadow_map_designator(designator: &mut Designator, map: &[(String, String)]) {
        match designator {
            Designator::Index(e) => Self::apply_shadow_map_expr(e, map),
            Designator::Range(l, r) => {
                Self::apply_shadow_map_expr(l, map);
                Self::apply_shadow_map_expr(r, map);
            },
            Designator::Chain(items) => {
                for item in items {
                    Self::apply_shadow_map_designator(item, map);
                }
            },
            Designator::Field(_) => {},
        }
    }

    fn resolve_nonnull_params(params: &[Param], attrs: &ParsedAttrs) -> Vec<usize> {
        let Some(requested) = &attrs.nonnull_params else {
            return Vec::new();
        };
        if requested.is_empty() {
            return params
                .iter()
                .enumerate()
                .filter(|(_, p)| matches!(&p.ty, Type::Ptr(_)))
                .map(|(index, _)| index)
                .collect();
        }
        let mut indices: Vec<usize> = requested
            .iter()
            .copied()
            .filter(|index| {
                params
                    .get(*index)
                    .is_some_and(|p| matches!(&p.ty, Type::Ptr(_)))
            })
            .collect();
        indices.sort_unstable();
        indices.dedup();
        indices
    }

    /// 属性里的数值实参：可以是字面量，也可以是**常量表达式**。必须是常量表达式：
    /// `include/acpi/acoutput.h` 的 `ACPI_PRINTF_LIKE(c)` 展开成
    /// `__attribute__((format(printf, 6, (6) + 1)))`，旧写法只认裸数字，于是第三个参数
    /// 读到 `6` 就停（`+ 1` 被后面的扫尾循环丢掉）⇒「第一个变参」的下标退化成格式串自己，
    /// 每一条转换说明符都比错一格：实测 `drivers/acpi/acpica/dswstate.o` 19 条 W0003
    /// （`%X` 拿到 `const char *`），而同一行里 `%p`/`%s` 因为类型巧合没报错。
    /// 全树这类误报共 ~350 条（ACPI 自带的 `acpi_debug_print`/`acpi_error`/`acpi_os_printf` 等）。
    fn attr_uint_arg(&mut self) -> Option<u32> {
        // 收集本槽的 token 文本直到 `,` 或 `)`（深度 0），拼成表达式后折叠。
        // 不用 `parse_expr_bp`：它在属性上下文里只吃到了第一个操作数（实测
        // `format(printf, 6, 6+1)` 折成 6 而非 7，而括号版 `(6)+1` 倒是能读），
        // 而拼文本再折叠对两种写法都给同一个答案（复用内联汇编位移那套判据，
        // 不另建第二个算术子集）。
        let mut text = String::new();
        let mut depth = 0usize;
        while !matches!(self.cur.kind, TokKind::Eof) {
            match self.cur.kind {
                TokKind::Comma | TokKind::RParen if depth == 0 => break,
                TokKind::LParen => {
                    depth += 1;
                    text.push('(');
                },
                TokKind::RParen => {
                    depth = depth.saturating_sub(1);
                    text.push(')');
                },
                _ => text.push_str(&self.cur.text),
            }
            self.advance();
        }
        if text.trim().is_empty() {
            return None;
        }
        let v = crate::codegen::x86_64::Codegen::eval_pure_numeric_arith(&text)?;
        u32::try_from(v).ok()
    }

    fn is_type_start(&self) -> bool {
        matches!(
            self.cur.kind,
            TokKind::KwInt
                | TokKind::KwChar
                | TokKind::KwLong
                | TokKind::KwVoid
                | TokKind::KwShort
                | TokKind::KwUnsigned
                | TokKind::KwSigned
                | TokKind::KwFloat
                | TokKind::KwDouble
                | TokKind::KwStruct
                | TokKind::KwUnion
                | TokKind::KwEnum
                | TokKind::KwConst
                | TokKind::KwVolatile
                | TokKind::KwStatic
                | TokKind::KwExtern
                | TokKind::KwInline
                | TokKind::KwRegister
                | TokKind::KwAuto
                | TokKind::KwTypedef
                | TokKind::KwAtomic
                | TokKind::KwFract
                | TokKind::KwAccum
                | TokKind::KwComplex
                | TokKind::KwImaginary
                | TokKind::KwDecimal32
                | TokKind::KwDecimal64
                | TokKind::KwDecimal128
                | TokKind::KwBool
                | TokKind::KwChar8
                | TokKind::KwChar16
                | TokKind::KwChar32
                | TokKind::KwInt128
                | TokKind::KwUInt128
        ) || (self.cur.kind == TokKind::Ident
            // 局部变量遮蔽 typedef: 若同名局部变量存在，不应视为类型起始
            && !self.locals.contains_key(&self.cur.text)
            // __seg_fs / __seg_gs / __seg_cs / __seg_ds / __seg_es / __seg_ss
            // 出现在类型最前 (如 `sizeof(__seg_gs int)`), 是类型起始.
            // __attribute__ 出现在类型之前 (如函数参数中
            // `__attribute__((vector_size(16))) int t`),
            // 也是类型起始; 否则 parse_params 会误判为 K&R 参数名.
            && (matches!(
                self.cur.text.as_str(),
                "__seg_fs"
                    | "__seg_gs"
                    | "__seg_cs"
                    | "__seg_ds"
                    | "__seg_es"
                    | "__seg_ss"
                    | "__attribute__"
            ) || Self::is_type_specifier_ident(&self.cur.text, &self.typedefs, self.opts.is_c23)))
    }

    /// 检查在 `unsigned` 被消费后, 当前 token 是否是可扩展类型的关键字.
    /// 用于判断 `unsigned` 是完整类型 (`unsigned x`) 还是类型前缀 (`unsigned char`).
    fn is_peek_type_start_after_unsigned(&self) -> bool {
        matches!(
            self.cur.kind,
            TokKind::KwChar
                | TokKind::KwInt
                | TokKind::KwShort
                | TokKind::KwLong
                | TokKind::KwConst
                | TokKind::KwVolatile
                | TokKind::KwRestrict
                | TokKind::KwSigned
                | TokKind::KwUnsigned
                | TokKind::KwComplex
                | TokKind::KwImaginary
                | TokKind::KwInt128
                | TokKind::KwUInt128
        )
    }

    /// 检查当前 `__attribute__` 是独立语句还是声明前缀.
    /// 通过前瞻: 跳过 __attribute__((...)) 后检查后续 token.
    /// 若后续是 `;` 或语句上下文, 返回 true (独立语句).
    /// 若后续是 extern/static/typedef/类型关键字等, 返回 false (声明).
    fn is_attribute_stmt(&self) -> bool {
        // 计算当前 __attribute__ token 在源码中的字节偏移.
        // self.cur.span.line/col 是 1-based.
        let src = &self.lex.src;
        let target_line = self.cur.span.line as usize;
        let mut p = 0;
        let mut cur_line = 1;
        while p < src.len() && cur_line < target_line {
            if src[p] == b'\n' {
                cur_line += 1;
            }
            p += 1;
        }
        // p 现在指向目标行的起始, 加上 col-1 得到 token 起始位置
        p += (self.cur.span.col as usize).saturating_sub(1);
        // 跳过 __attribute__
        while p < src.len() && ((src[p] as char).is_ascii_alphanumeric() || src[p] == b'_') {
            p += 1;
        }
        // 跳过空白
        while p < src.len() && (src[p] as char).is_ascii_whitespace() {
            p += 1;
        }
        // 应该看到 ((
        if p + 1 < src.len() && src[p] == b'(' && src[p + 1] == b'(' {
            p += 2;
            let mut depth = 2i32;
            while p < src.len() && depth > 0 {
                if src[p] == b'(' {
                    depth += 1;
                } else if src[p] == b')' {
                    depth -= 1;
                }
                p += 1;
            }
            // 跳过空白
            while p < src.len() && (src[p] as char).is_ascii_whitespace() {
                p += 1;
            }
            // 检查后续字符
            if p < src.len() {
                let ch = src[p] as char;
                // `;` 表示独立语句
                if ch == ';' {
                    return true;
                }
                // `{` 表示独立语句 (do-while 宏等)
                if ch == '{' {
                    return true;
                }
                // 字母/下划线: 检查是否是声明关键字
                if ch.is_ascii_alphabetic() || ch == '_' {
                    let start = p;
                    while p < src.len() && (src[p] as char).is_ascii_alphanumeric()
                        || (p < src.len() && src[p] == b'_')
                    {
                        p += 1;
                    }
                    let word = std::str::from_utf8(&src[start..p]).unwrap_or("");
                    // 声明关键字 => 不是独立语句
                    return !matches!(
                        word,
                        "extern"
                            | "static"
                            | "typedef"
                            | "register"
                            | "inline"
                            | "void"
                            | "int"
                            | "char"
                            | "float"
                            | "double"
                            | "struct"
                            | "union"
                            | "enum"
                            | "const"
                            | "volatile"
                            | "unsigned"
                            | "signed"
                            | "long"
                            | "short"
                            | "_Bool"
                            | "bool"
                            | "__extension__"
                    );
                }
                // 其他字符 (如 `*`, `(` 等) => 可能是声明
                return false;
            }
        }
        // 默认: 作为语句处理
        true
    }

    /// 声明上下文允许把 `unknown_type value` 交给 parse_type 产生精确诊断，
    /// 但表达式中的 `(value * other)` 不能因此被误判为类型名。
    fn is_decl_start(&self) -> bool {
        // __attribute__: 在语句起始位置永远是声明 (gcc 扩展). 例如
        // 内核 BUILD_BUG_ON 宏展开: do { __attribute__((__noreturn__))
        // extern void f(void) __attribute__((__error__("..."))); ... } while (0)
        // 若不识别 __attribute__ 为声明起始, 解析器会落入 expression 分支
        // 而报 "expected ';', got KwExtern".
        if self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
            return true;
        }
        // C11/C23 static_assert: 声明上下文 (parse_decl 中求值并丢弃)
        if self.cur.kind == TokKind::Ident
            && (self.cur.text == "_Static_assert" || self.cur.text == "static_assert")
        {
            return true;
        }
        self.is_type_start()
            || (self.cur.kind == TokKind::Ident
                && self.cur.text != "_Generic"
                && self.cur.text != "nullptr"
                // 局部变量遮蔽 typedef 时不应视为声明起始
                && !self.locals.contains_key(&self.cur.text)
                && Self::is_type_specifier_ident(&self.cur.text, &self.typedefs, self.opts.is_c23)
                && matches!(self.peek.kind, TokKind::Ident | TokKind::Star))
    }

    fn is_peek_type_start(&self) -> bool {
        matches!(
            self.peek.kind,
            TokKind::KwInt
                | TokKind::KwChar
                | TokKind::KwLong
                | TokKind::KwVoid
                | TokKind::KwShort
                | TokKind::KwUnsigned
                | TokKind::KwSigned
                | TokKind::KwFloat
                | TokKind::KwDouble
                | TokKind::KwStruct
                | TokKind::KwUnion
                | TokKind::KwEnum
                | TokKind::KwConst
                | TokKind::KwVolatile
                | TokKind::KwStatic
                | TokKind::KwExtern
                | TokKind::KwInline
                | TokKind::KwRegister
                | TokKind::KwAuto
                | TokKind::KwTypedef
                | TokKind::KwAtomic
                | TokKind::KwFract
                | TokKind::KwAccum
                | TokKind::KwComplex
                | TokKind::KwImaginary
                | TokKind::KwDecimal32
                | TokKind::KwDecimal64
                | TokKind::KwDecimal128
                | TokKind::KwBool
                | TokKind::KwChar8
                | TokKind::KwChar16
                | TokKind::KwChar32
                | TokKind::KwInt128
                | TokKind::KwUInt128
        ) || (self.peek.kind == TokKind::Ident
            // __seg_fs / __seg_gs / __seg_cs / __seg_ds / __seg_es / __seg_ss
            // 在类型最前 (sizeof/Alignof 等), 应识别为 peek 类型起始.
            && (matches!(
                self.peek.text.as_str(),
                "__seg_fs"
                    | "__seg_gs"
                    | "__seg_cs"
                    | "__seg_ds"
                    | "__seg_es"
                    | "__seg_ss"
            ) || Self::is_type_specifier_ident(&self.peek.text, &self.typedefs, self.opts.is_c23)))
    }

    fn parse_stmt(&mut self) -> Option<Stmt> {
        let sp = self.cur.span.clone();
        match self.cur.kind {
            // case/default 在嵌套语句中出现 (如 switch 内 if 中的 case):
            // 作为空语句处理, switch 的 parse_cases/parse_cases_no_brace
            // 会在外层收集实际的 case 标签.
            TokKind::KwCase => {
                self.advance();
                let _low = self.parse_expr();
                if self.cur.kind == TokKind::Ellipsis {
                    self.advance();
                    let _hi = self.parse_expr();
                }
                let _ = self.expect(TokKind::Colon, "':'");
                // 返回空语句作为占位
                Some(Stmt::Expr {
                    e: Expr::Int {
                        v: 0,
                        span: sp.clone(),
                        ty: int_t(),
                    },
                    span: sp,
                })
            },
            TokKind::KwDefault => {
                self.advance();
                let _ = self.expect(TokKind::Colon, "':'");
                Some(Stmt::Expr {
                    e: Expr::Int {
                        v: 0,
                        span: sp.clone(),
                        ty: int_t(),
                    },
                    span: sp,
                })
            },
            TokKind::KwReturn => {
                self.advance();
                let val = if self.cur.kind != TokKind::Semi {
                    Some(self.parse_expr()?)
                } else {
                    None
                };
                if !self.expect(TokKind::Semi, "';'") {
                    return None;
                }
                Some(Stmt::Return { val, span: sp })
            },
            TokKind::Semi => {
                self.advance();
                Some(Stmt::Expr {
                    e: Expr::Int {
                        v: 0,
                        span: sp.clone(),
                        ty: int_t(),
                    },
                    span: sp,
                })
            },
            TokKind::LBrace => {
                self.advance();
                // C11 6.2.1: 嵌套块引入新作用域
                // 使用 push/pop 代替 clone/restore, 消除 O(vars) 克隆
                self.locals.push_scope();
                let b = self.parse_block();
                if self.block_ended_with_case {
                    // Duff's device: 块因 case/default 而提前终止.
                    // 不消费 '}' (留给 parse_cases 处理).
                    // Scope 必须保留, 直到 parse_cases 消费此 '}' 时再 pop,
                    // 否则 case body { VdbeCursor *pC; ... } 声明的局部变量
                    // 会被过早销毁, 后续 pC->xxx 查找失败退化为 int.
                    self.block_ended_with_case = false;
                    self.pending_close_brace += 1;
                    // 收尾表与 pending_close_brace 一一对应; 是否属于某个 if 的
                    // then 分支由 KwIf 分支事后回填 (见 `duff_close_fixups`)。
                    self.duff_close_fixups.push(None);
                    Some(Stmt::Block { b, span: sp })
                } else {
                    self.locals.pop_scope();
                    if !self.expect(TokKind::RBrace, "'}'") {
                        return None;
                    }
                    Some(Stmt::Block { b, span: sp })
                }
            },
            TokKind::KwIf => {
                self.advance();
                if !self.expect(TokKind::LParen, "'('") {
                    return None;
                }
                let cond = self.parse_expr()?;
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                let p0 = self.pending_close_brace;
                let then_ = Box::new(self.parse_stmt()?);
                // `if (c) { fallthrough; case X: ... } else ...`：case 标签落在
                // then 块里，块在 case 处提前终止（Duff 机制），此刻 token 是
                // case 而不是 else —— else 还在 case 体之后。推迟到 parse_cases
                // 消费该块 '}' 时再解析，这里先在对应的收尾表项上登记本 if
                // （表顶 = 最后压入 = 最外层块 = 本 then 块）。
                let then_ended_with_case = self.pending_close_brace > p0;
                if then_ended_with_case {
                    let skip = format!("__dcc_duff_skip_{}", self.shadow_counter);
                    self.shadow_counter += 1;
                    if let Some(slot) = self.duff_close_fixups.last_mut() {
                        *slot = Some((sp.clone(), skip));
                    }
                }
                let else_ = if !then_ended_with_case && self.cur.kind == TokKind::KwElse {
                    self.advance();
                    Some(Box::new(self.parse_stmt()?))
                } else {
                    None
                };
                Some(Stmt::If {
                    cond,
                    then_,
                    else_,
                    span: sp,
                })
            },
            TokKind::KwWhile => {
                self.advance();
                if !self.expect(TokKind::LParen, "'('") {
                    return None;
                }
                let cond = self.parse_expr()?;
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                Some(Stmt::While {
                    cond,
                    body: Box::new(self.parse_stmt()?),
                    span: sp,
                })
            },
            TokKind::KwDo => {
                self.advance();
                let body = Box::new(self.parse_stmt()?);
                if !self.expect(TokKind::KwWhile, "'while'") {
                    return None;
                }
                if !self.expect(TokKind::LParen, "'('") {
                    return None;
                }
                let cond = self.parse_expr()?;
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                if !self.expect(TokKind::Semi, "';'") {
                    return None;
                }
                Some(Stmt::Do {
                    body,
                    cond,
                    span: sp,
                })
            },
            TokKind::KwFor => {
                self.advance();
                if !self.expect(TokKind::LParen, "'('") {
                    return None;
                }
                // C99 6.8.5.3：for-init 的声明有自己的作用域，循环结束就消失。
                // 没有这层作用域时，前一个 `for (int i…)` 的 `i` 留在 locals 里，
                // 同一个块里后一个 `for (int i…)` 会被误判为遮蔽而改名。
                self.locals.push_scope();
                // for-init 里的声明与块内声明一样要参与遮蔽重命名。
                // 现场（7.1 内核 `scoped_guard`）：宏把它展开成
                // `for (CLASS(_name, scope)(args), *done = NULL; ...)`，内外层
                // 两个守卫都叫 `scope`。块内声明有 rename_shadow_var 兜住，
                // for-init 没有 ⇒ 两个 `scope` 共用一帧槽（var_map 以名字索引），
                // 内层 spinlock 守卫覆写外层 mutex 守卫，外层清理时把 spinlock
                // 指针当 mutex 解，真正的 mm->mm_cid.mutex 永不释放：
                // `clone3`/`do_exit` 全部阻塞在 sched_mm_cid_fork/exit。
                // 映射只覆盖 cond/step/body —— 这正是 C 的 for-init 作用域。
                let mut init_shadow: Vec<(String, String)> = Vec::new();
                let init = if self.cur.kind == TokKind::Semi {
                    self.advance();
                    None
                } else if self.is_decl_start() {
                    // 快照：parse_decl 会把新声明插进 locals，必须在它之前记录
                    // 「这个块里已经有什么名字」，否则遮蔽判据对自身恒真。
                    let pre_names = self.locals.all_keys();
                    let dsp = self.cur.span.clone(); // 与 parse_stmt 的声明块同 span
                    let ds = self.parse_decl()?;
                    let mut items = Vec::new();
                    for d in ds {
                        let shadowed = match &d {
                            Decl::Var(v) => {
                                !v.is_extern
                                    && (pre_names.contains(v.name.name.as_str())
                                        || self.globals.contains_key(v.name.name.as_str())
                                        || (self.force_unique_locals > 0 && !v.is_static))
                            },
                            _ => false,
                        };
                        let (d, new_mapping) = if self.in_function {
                            self.rename_shadow_var_if(d, shadowed)
                        } else {
                            (d, None)
                        };
                        let mut d = d;
                        if !init_shadow.is_empty() {
                            Self::apply_shadow_map_decl(&mut d, &init_shadow);
                        }
                        if let Some((old, new)) = new_mapping {
                            init_shadow.push((old, new));
                        }
                        items.push(BlockItem::Decl(d));
                    }
                    Some(Box::new(Stmt::Block {
                        b: Block {
                            items,
                            span: dsp.clone(),
                        },
                        span: dsp,
                    }))
                } else {
                    Some(Box::new(self.parse_stmt()?))
                };
                let mut cond = if self.cur.kind == TokKind::Semi {
                    None
                } else {
                    Some(self.parse_expr()?)
                };
                if !self.expect(TokKind::Semi, "';'") {
                    return None;
                }
                let mut step = if self.cur.kind == TokKind::RParen {
                    None
                } else {
                    Some(self.parse_expr()?)
                };
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                let mut body = Box::new(self.parse_stmt()?);
                self.locals.pop_scope();
                if !init_shadow.is_empty() {
                    if let Some(e) = cond.as_mut() {
                        Self::apply_shadow_map_expr(e, &init_shadow);
                    }
                    if let Some(e) = step.as_mut() {
                        Self::apply_shadow_map_expr(e, &init_shadow);
                    }
                    Self::apply_shadow_map_stmt(&mut body, &init_shadow);
                }
                Some(Stmt::For {
                    init,
                    cond,
                    step,
                    body,
                    span: sp,
                })
            },
            TokKind::KwBreak => {
                self.advance();
                if !self.expect(TokKind::Semi, "';'") {
                    return None;
                }
                Some(Stmt::Break { span: sp })
            },
            TokKind::KwContinue => {
                self.advance();
                if !self.expect(TokKind::Semi, "';'") {
                    return None;
                }
                Some(Stmt::Continue { span: sp })
            },
            TokKind::KwSwitch => {
                self.advance();
                if !self.expect(TokKind::LParen, "'('") {
                    return None;
                }
                let expr = self.parse_expr()?;
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                if self.cur.kind == TokKind::LBrace {
                    self.advance();
                    self.in_switch_depth += 1;
                    let (cases, prelude) = self.parse_cases();
                    self.in_switch_depth -= 1;
                    if !self.expect(TokKind::RBrace, "'}'") {
                        return None;
                    }
                    Some(Stmt::Switch {
                        expr,
                        cases,
                        prelude,
                        span: sp,
                    })
                } else {
                    // switch (expr) statement without braces
                    self.in_switch_depth += 1;
                    let cases = self.parse_cases_no_brace();
                    self.in_switch_depth -= 1;
                    Some(Stmt::Switch {
                        expr,
                        cases,
                        prelude: vec![],
                        span: sp,
                    })
                }
            },
            TokKind::KwGoto => {
                self.advance();
                // goto *expr: 间接跳转 (GCC 扩展)
                if self.cur.kind == TokKind::Star {
                    self.advance();
                    let expr = self.parse_expr()?;
                    if !self.expect(TokKind::Semi, "';'") {
                        return None;
                    }
                    Some(Stmt::GotoIndirect {
                        expr: Box::new(expr),
                        span: sp,
                    })
                } else {
                    let t = self.parse_ident()?;
                    if !self.expect(TokKind::Semi, "';'") {
                        return None;
                    }
                    Some(Stmt::Goto {
                        target: t,
                        span: sp,
                    })
                }
            },
            // __attribute__((...)) 作为独立语句: 跳过属性和后续分号.
            // GCC 代码中常用 __attribute__((fallthrough)); 标记 switch case 贯穿.
            TokKind::Ident if self.cur.text == "__attribute__" => {
                self.skip_attributes();
                if self.cur.kind == TokKind::Semi {
                    self.advance();
                }
                Some(Stmt::Expr {
                    e: Expr::Int {
                        v: 0,
                        span: sp.clone(),
                        ty: int_t(),
                    },
                    span: sp,
                })
            },
            // asm goto 语句；普通 asm 在同 arm 内走 parse_expr
            TokKind::Ident if matches!(self.cur.text.as_str(), "__asm__" | "__asm" | "asm") => {
                if self.probe_asm_goto() {
                    self.advance(); // asm
                    self.skip_asm_qualifiers();
                    self.advance(); // goto
                    self.skip_asm_qualifiers();
                    // asm goto is always volatile per GCC semantics
                    if self.cur.kind != TokKind::LParen {
                        self.err_here("E0001", "expected '(' after asm goto", None);
                        return None;
                    }
                    self.advance(); // (
                                    // 解析汇编字符串
                    let mut asm_str = String::new();
                    while self.cur.kind == TokKind::StringLit {
                        asm_str.push_str(&Self::decode_string_literal(&self.cur.text));
                        self.advance();
                    }
                    // 解析 : outputs : inputs : clobbers : goto_labels
                    let mut outputs = vec![];
                    let mut output_names = vec![];
                    let mut output_constraints = vec![];
                    let mut inputs = vec![];
                    let mut input_names = vec![];
                    let mut input_constraints = vec![];
                    let mut clobbers = vec![];
                    let mut goto_labels = vec![];
                    if self.cur.kind == TokKind::Colon {
                        self.advance();
                        let (o, n, c) = self.parse_asm_operand_list();
                        outputs = o;
                        output_names = n;
                        output_constraints = c;
                    }
                    if self.cur.kind == TokKind::Colon {
                        self.advance();
                        let (o, n, c) = self.parse_asm_operand_list();
                        inputs = o;
                        input_names = n;
                        input_constraints = c;
                    }
                    if self.cur.kind == TokKind::Colon {
                        self.advance();
                        clobbers = self.parse_asm_clobber_list();
                    }
                    if self.cur.kind == TokKind::Colon {
                        self.advance();
                        goto_labels = self.parse_asm_label_list();
                    }
                    // 诊断: 检查 asm 模板中引用的标签是否都在 goto label 列表中。
                    // 越界/缺失保持 W0004 warning，不阻断后续解析。
                    self.validate_asm_goto_labels(
                        &asm_str,
                        &goto_labels,
                        outputs.len() + inputs.len(),
                    );
                    // 语义校验: 约束前缀/重名/类型匹配/占位符数量
                    self.validate_asm_semantics(
                        &asm_str,
                        &outputs,
                        &output_names,
                        &output_constraints,
                        &inputs,
                        &input_names,
                        &input_constraints,
                        &sp,
                    );
                    if self.cur.kind == TokKind::RParen {
                        self.advance();
                    }
                    if self.cur.kind == TokKind::Semi {
                        self.advance();
                    }
                    Some(Stmt::AsmGoto {
                        asm_str,
                        outputs,
                        output_names,
                        output_constraints,
                        inputs,
                        input_names,
                        input_constraints,
                        clobbers,
                        goto_labels,
                        volatile: true, // asm goto is always volatile
                        span: sp,
                    })
                } else {
                    let e = self.parse_expr()?;
                    self.check_nodiscard_call(&e);
                    if !self.expect(TokKind::Semi, "';'") {
                        return None;
                    }
                    Some(Stmt::Expr { e, span: sp })
                }
            },
            // GNU 扩展: `__label__ name;` 块内局部 label 声明 (可多个, 逗号分隔)。
            // 声明本身无运行时代码; 后面的 goto 由 Stmt::Goto 处理。
            TokKind::Ident if self.cur.text == "__label__" => {
                self.advance();
                loop {
                    self.parse_ident()?;
                    if self.cur.kind == TokKind::Comma {
                        self.advance();
                    } else {
                        break;
                    }
                }
                if !self.expect(TokKind::Semi, "';'") {
                    return None;
                }
                Some(Stmt::Expr {
                    e: Expr::Int {
                        v: 0,
                        span: sp.clone(),
                        ty: int_t(),
                    },
                    span: sp,
                })
            },
            TokKind::Ident if self.peek.kind == TokKind::Colon => {
                let nm = self.parse_ident()?;
                self.advance();
                // switch 内 `label: case X:`：标签后直接跟 case/default
                if matches!(self.cur.kind, TokKind::KwCase | TokKind::KwDefault | TokKind::RBrace) {
                    Some(Stmt::Label {
                        name: nm,
                        stmt: Box::new(Stmt::Block {
                            b: Block {
                                items: vec![],
                                span: sp.clone(),
                            },
                            span: sp.clone(),
                        }),
                        span: sp,
                    })
                } else {
                    Some(Stmt::Label {
                        name: nm,
                        stmt: Box::new(self.parse_stmt()?),
                        span: sp,
                    })
                }
            },
            _ if self.is_decl_start() => {
                let ds = self.parse_decl()?;
                let items = ds.into_iter().map(BlockItem::Decl).collect();
                Some(Stmt::Block {
                    b: Block {
                        items,
                        span: sp.clone(),
                    },
                    span: sp,
                })
            },
            _ => {
                let e = self.parse_expr()?;
                // C23 [[nodiscard]]: 调用结果被丢弃时发射警告
                self.check_nodiscard_call(&e);
                if !self.expect(TokKind::Semi, "';'") {
                    return None;
                }
                Some(Stmt::Expr { e, span: sp })
            },
        }
    }

    /// 消费一个 Duff 内层块的 '}'（scope/shadow 栈同步收尾），并在该块属于某个
    /// `if` 的 then 分支时补完被推迟的收尾工作：
    ///
    /// ```c
    /// if (c) {
    ///     fallthrough;
    /// case X:            /* 标签落在 then 块里，块在 case 处结束 */
    ///     body
    /// } else
    ///     E;
    /// ```
    ///
    /// `}` 之后才是 else。GCC 语义：c 真走 body；c 假只走 E 并跳过 body；从
    /// switch 跳到 case X 也走 body。落到 AST 上：把 else 接回 if，在 `}` 处
    /// （body 之后）插一个跳过标签，假路径 `goto` 过去。没有 else 时同样要
    /// goto —— 否则假路径会直接落进紧随其后的 case 体。
    fn close_duff_nested_block(
        &mut self,
        items: &mut Vec<BlockItem>,
        cases: &mut [Case],
        prelude: &mut [BlockItem],
    ) {
        self.pending_close_brace -= 1;
        self.locals.pop_scope(); // 与 LBrace push_scope 配对
        self.duff_shadow_stack.pop(); // 该 Duff 块作用域结束
        let fix = if self.duff_close_fixups.is_empty() {
            None
        } else {
            self.duff_close_fixups.remove(0)
        };
        self.advance(); // consume the nested block's '}'
        let Some((if_span, skip_label)) = fix else {
            return;
        };
        // else 语句（若有）按仍打开的 Duff 块做遮蔽改名，与 parse_cases 里
        // 普通语句一致。
        let mut else_stmt = if self.cur.kind == TokKind::KwElse {
            self.advance();
            self.parse_stmt()
        } else {
            None
        };
        if let Some(e) = else_stmt.as_mut() {
            if !self.duff_shadow_stack.is_empty() {
                let m = self.active_duff_map();
                Self::apply_shadow_map_stmt(e, &m);
            }
        }
        let sp = self.cur.span.clone();
        let goto = Stmt::Goto {
            target: Ident {
                name: skip_label.clone(),
                span: sp.clone(),
            },
            span: sp.clone(),
        };
        // 假路径 = else（若有）+ 跳过 body。
        let new_else = match else_stmt {
            Some(e) => Stmt::Block {
                b: Block {
                    items: vec![BlockItem::Stmt(e), BlockItem::Stmt(goto)],
                    span: sp.clone(),
                },
                span: sp.clone(),
            },
            None => goto,
        };
        // 找到登记的那个 if（span 在函数内唯一）并接上 else。
        let target = cases
            .last_mut()
            .and_then(|c| Self::find_if_by_span(&mut c.body.items, &if_span))
            .or_else(|| Self::find_if_by_span(prelude, &if_span));
        match target {
            Some(Stmt::If { else_, .. }) => *else_ = Some(Box::new(new_else)),
            _ => {
                debug_assert!(false, "duff if fixup: if span not found");
            },
        }
        // 跳过标签插在 case 体当前末尾（即原来 '}' 的位置）：假路径从这里
        // 继续，真路径与跳转到 case 的路径都从上面的 body 落下来。
        items.push(BlockItem::Stmt(Stmt::Label {
            name: Ident {
                name: skip_label,
                span: sp.clone(),
            },
            stmt: Box::new(Stmt::Block {
                b: Block {
                    items: vec![],
                    span: sp.clone(),
                },
                span: sp.clone(),
            }),
            span: sp,
        }));
    }

    /// 在语句树里按 span 找那个尚未收尾（else 还空着）的 `if`。
    fn find_if_by_span<'s>(items: &'s mut [BlockItem], want: &Span) -> Option<&'s mut Stmt> {
        fn walk<'s>(s: &'s mut Stmt, want: &Span) -> Option<&'s mut Stmt> {
            if matches!(s, Stmt::If { span, else_: None, .. } if span == want) {
                return Some(s);
            }
            match s {
                Stmt::Block { b, .. } => Parser::find_if_by_span(&mut b.items, want),
                Stmt::If { then_, else_, .. } => {
                    if let Some(f) = walk(then_, want) {
                        return Some(f);
                    }
                    else_.as_deref_mut().and_then(|e| walk(e, want))
                },
                Stmt::While { body, .. } | Stmt::Do { body, .. } | Stmt::For { body, .. } => {
                    walk(body, want)
                },
                Stmt::Switch { cases, prelude, .. } => {
                    for c in cases {
                        if let Some(f) = Parser::find_if_by_span(&mut c.body.items, want) {
                            return Some(f);
                        }
                    }
                    Parser::find_if_by_span(prelude, want)
                },
                Stmt::Label { stmt, .. } => walk(stmt, want),
                _ => None,
            }
        }
        for item in items.iter_mut() {
            if let BlockItem::Stmt(s) = item {
                if let Some(f) = walk(s, want) {
                    return Some(f);
                }
            }
        }
        None
    }

    fn parse_cases(&mut self) -> (Vec<Case>, Vec<BlockItem>) {
        let mut cases = vec![];
        let mut prelude: Vec<BlockItem> = vec![];
        loop {
            // Duff's device: 如果当前 '}' 是内层块的 (因 case 标签中断而未消费),
            // 消费它并继续解析, 而不是终止 switch.
            if self.cur.kind == TokKind::RBrace {
                if self.pending_close_brace > 0 {
                    // 此处尚无 case 体可容纳跳过标签；先落进前驱段。
                    let mut sink: Vec<BlockItem> = vec![];
                    self.close_duff_nested_block(&mut sink, &mut cases, &mut prelude);
                    prelude.extend(sink);
                    continue;
                }
                break; // switch body's '}'
            }
            if self.cur.kind == TokKind::Eof {
                break;
            }
            let sp = self.cur.span.clone();
            let (val, range_end) = if self.cur.kind == TokKind::KwCase {
                self.advance();
                let low = self.parse_expr();
                let mut hi = None;
                if self.cur.kind == TokKind::Ellipsis {
                    self.advance();
                    hi = self.parse_expr();
                }
                let _ = self.expect(TokKind::Colon, "':'");
                (low, hi)
            } else if self.cur.kind == TokKind::KwDefault {
                self.advance();
                let _ = self.expect(TokKind::Colon, "':'");
                (None, None)
            } else {
                // 非 case/default 的起始位置: 这是 switch 体的「前驱段」
                // (C 允许 `switch(x){ foo: case 1: ... }` / `do{}while(0); case 1:`)。
                // 老代码按 token 裸跳过, 把 `foo:` 这样的 goto 标签直接吞掉,
                // 导致后面的 `goto foo;` 解析到一个从未发射的内部标签 ⇒ E1102。
                // 改为真实解析语句/声明, 并收集进 prelude; 解析器本身在遇到
                // case/default 或 switch 体的 '}' 时会自然停住 (parse_block /
                // parse_stmt 通过 `block_ended_with_case` / pending_close_brace
                // 协议交还控制权)。
                let mut items = vec![];
                loop {
                    if self.cur.kind == TokKind::Eof {
                        break;
                    }
                    if self.cur.kind == TokKind::RBrace {
                        if self.pending_close_brace > 0 {
                            self.close_duff_nested_block(&mut items, &mut cases, &mut prelude);
                            continue;
                        }
                        break; // switch 体的 }
                    }
                    if matches!(self.cur.kind, TokKind::KwCase | TokKind::KwDefault) {
                        break;
                    }
                    if self.is_decl_start() {
                        match self.parse_decl() {
                            Some(ds) => {
                                for d in ds {
                                    self.hoist_block_extern(&d);
                                    items.push(BlockItem::Decl(d));
                                }
                            },
                            None => {
                                self.advance();
                            },
                        }
                    } else {
                        match self.parse_stmt() {
                            Some(s) => items.push(BlockItem::Stmt(s)),
                            None => {
                                self.advance();
                            },
                        }
                    }
                }
                prelude = items;
                continue;
            };
            let mut items = vec![];
            loop {
                // Duff's device: pending close brace from nested block
                if self.cur.kind == TokKind::RBrace {
                    if self.pending_close_brace > 0 {
                        self.close_duff_nested_block(&mut items, &mut cases, &mut prelude);
                        continue; // continue parsing case body
                    }
                    break; // switch body's '}'
                }
                if matches!(self.cur.kind, TokKind::KwCase | TokKind::KwDefault | TokKind::Eof) {
                    break;
                }
                // C23 [[attributes]] in case body (e.g. [[fallthrough]])
                if self.cur.kind == TokKind::LBracket && self.peek.kind == TokKind::LBracket {
                    let attr_span = self.cur.span.clone();
                    self.parse_std_attributes();
                    if self.decl_attrs.is_fallthrough {
                        self.decl_attrs.is_fallthrough = false;
                        items.push(BlockItem::Stmt(Stmt::Fallthrough { span: attr_span }));
                    }
                    continue;
                }
                // __attribute__((...)) 作为独立语句 (如 ATTRIBUTE_FALLTHROUGH)
                // 必须在 is_decl_start() 之前检查, 否则 __attribute__
                // 会被 is_decl_start() 误判为声明起始而进入 parse_decl.
                if self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
                    // 检查后面是否有 extern/static/typedef 等声明关键字
                    // 如果只是 __attribute__((fallthrough)); 则作为语句处理
                    if self.is_attribute_stmt() {
                        // 探测是否是 fallthrough 属性, 用于 C23 诊断.
                        //
                        // 名字必须按 GCC 的「保留标识符」写法归一化：内核的伪关键字
                        // `fallthrough;` 经 `include/linux/compiler_attributes.h:214` 展开成
                        // `__attribute__((__fallthrough__))`（**双侧下划线**），而
                        // `__has_attribute(__fallthrough__)` 在 dcc 下为真，所以内核只发这一种
                        // 形态。原先只比裸名 `fallthrough` ⇒ 全部不认，实测 localmodconfig 全树
                        // 44 185 条 W0501（主体是 `include/linux/signal.h` 的 `_SIG_SET_OP` 与
                        // `include/linux/mm.h` 的位图宏，每个含它的 TU 刷一遍）。
                        let is_fallthrough_attr = self
                            .lex
                            .gnu_attr_name_at(
                                self.cur.span.line as usize,
                                self.cur.span.col as usize,
                            )
                            .map(|n| n.trim_matches('_') == "fallthrough")
                            .unwrap_or(false);
                        let attr_span = self.cur.span.clone();
                        if let Some(_s) = self.parse_stmt() {
                            if is_fallthrough_attr {
                                items.push(BlockItem::Stmt(Stmt::Fallthrough { span: attr_span }));
                            } else {
                                items.push(BlockItem::Stmt(_s));
                            }
                            continue;
                        }
                    }
                }
                if self.is_decl_start() {
                    match self.parse_decl() {
                        Some(ds) => {
                            for mut d in ds {
                                // 词法上仍位于某个打开的 Duff 块内: 其初始化表达式
                                // 中的外层同名引用需改写为该块的 shadow 名。
                                if !self.duff_shadow_stack.is_empty() {
                                    let m = self.active_duff_map();
                                    Self::apply_shadow_map_decl(&mut d, &m);
                                }
                                self.hoist_block_extern(&d);
                                items.push(BlockItem::Decl(d));
                            }
                        },
                        None => {
                            self.advance();
                        },
                    }
                } else {
                    match self.parse_stmt() {
                        Some(mut s) => {
                            if !self.duff_shadow_stack.is_empty() {
                                let m = self.active_duff_map();
                                Self::apply_shadow_map_stmt(&mut s, &m);
                            }
                            items.push(BlockItem::Stmt(s));
                        },
                        None => {
                            self.advance();
                        },
                    }
                }
            }
            cases.push(Case {
                val,
                range_end,
                body: Block {
                    items,
                    span: sp.clone(),
                },
                span: sp,
            });
        }
        (cases, prelude)
    }

    /// Parse case/default labels for switch without braces.
    /// Stops after parsing the first non-case statement (the switch body).
    fn parse_cases_no_brace(&mut self) -> Vec<Case> {
        let mut cases = vec![];
        // Collect case/default labels
        loop {
            let sp = self.cur.span.clone();
            if self.cur.kind == TokKind::KwCase {
                self.advance();
                let low = self.parse_expr();
                let mut hi = None;
                if self.cur.kind == TokKind::Ellipsis {
                    self.advance();
                    hi = self.parse_expr();
                }
                let _ = self.expect(TokKind::Colon, "':'");
                cases.push(Case {
                    val: low,
                    range_end: hi,
                    body: Block {
                        items: vec![],
                        span: sp.clone(),
                    },
                    span: sp,
                });
            } else if self.cur.kind == TokKind::KwDefault {
                self.advance();
                let _ = self.expect(TokKind::Colon, "':'");
                cases.push(Case {
                    val: None,
                    range_end: None,
                    body: Block {
                        items: vec![],
                        span: sp.clone(),
                    },
                    span: sp,
                });
            } else {
                break;
            }
        }
        // Parse the body statement(s) - attach to last case
        if !cases.is_empty() {
            let mut items = vec![];
            // Parse statements until we hit something that's clearly outside
            // the switch: a label (non-case), or end of the enclosing block.
            while self.cur.kind != TokKind::RBrace
                && self.cur.kind != TokKind::Eof
                && self.cur.kind != TokKind::KwCase
                && self.cur.kind != TokKind::KwDefault
            {
                // Stop if we see a non-case label (like `lbl:`)
                if self.cur.kind == TokKind::Ident && self.peek.kind == TokKind::Colon {
                    break;
                }
                if self.is_decl_start() {
                    // A declaration at the start of a new statement likely
                    // means we've left the switch body.
                    break;
                }
                match self.parse_stmt() {
                    Some(s) => items.push(BlockItem::Stmt(s)),
                    None => break,
                }
                // After one statement, stop (switch without braces has
                // only one statement as body, but case labels can chain)
                if !items.is_empty() {
                    break;
                }
            }
            if let Some(last) = cases.last_mut() {
                last.body.items = items;
            }
        }
        cases
    }

    // Pratt 表达式
    fn parse_expr(&mut self) -> Option<Expr> {
        self.parse_expr_bp(0)
    }

    fn parse_expr_bp(&mut self, min_bp: u8) -> Option<Expr> {
        // 检查递归深度
        if self.enter_recursion().is_err() {
            self.err_here(
                "E0001",
                "maximum recursion depth exceeded (expression too nested)",
                Some("simplify the expression or reduce parentheses nesting"),
            );
            return None;
        }
        let result = self.parse_expr_bp_inner(min_bp);
        self.leave_recursion();
        result
    }

    fn parse_expr_bp_inner(&mut self, min_bp: u8) -> Option<Expr> {
        let mut lhs = self.parse_unary()?;
        loop {
            // 逗号运算符: bp=1, 最低优先级
            if self.cur.kind == TokKind::Comma && min_bp <= 1 {
                let sp = self.cur.span.clone();
                self.advance();
                let r = self.parse_expr_bp(1)?;
                let ty = r.ty();
                lhs = Expr::Comma {
                    l: Box::new(lhs),
                    r: Box::new(r),
                    span: sp,
                    ty,
                };
                continue;
            }
            if self.cur.kind == TokKind::Assign && min_bp <= 2 {
                let assign_sp = self.cur.span.clone();
                self.advance();
                let r = self.parse_expr_bp(2)?;
                let ty = lhs.ty();
                // C89 6.3.16: check const-qualified assignment target
                if let Some(name) = Self::assign_target_name(&lhs) {
                    if let Some(q) = self.var_qual_of(&name) {
                        if q.is_const() {
                            let msg = format!("assignment of read-only variable '{}'", name);
                            let hint = "variable was declared const";
                            if self.opts.permissive {
                                // GCC treats const-assignment as warning;
                                // -fpermissive matches that behaviour for
                                // kernel code that relies on this pattern.
                                self.diags.push(
                                    Diagnostic::warn("W0030", msg, assign_sp.clone())
                                        .with_hint(hint),
                                );
                            } else {
                                self.diags.push(
                                    Diagnostic::err("E0030", msg, assign_sp.clone())
                                        .with_hint(hint),
                                );
                            }
                        }
                    }
                }
                lhs = Expr::Assign {
                    op: BinOp::Add,
                    l: Box::new(lhs),
                    r: Box::new(r),
                    span: assign_sp,
                    ty,
                };
                continue;
            }
            if let Some(op) = self.compound_op() {
                if min_bp <= 2 {
                    let compound_sp = self.cur.span.clone();
                    self.advance();
                    let r = self.parse_expr_bp(2)?;
                    // 展开 lhs += e → target = lhs + e
                    // 提取赋值目标 (如果 lhs 已是 Assign, 提取其目标)
                    let target = Self::assign_target(&lhs);
                    // C89 6.3.16: check const-qualified compound assignment target
                    if let Some(name) = Self::assign_target_name(&target) {
                        if let Some(q) = self.var_qual_of(&name) {
                            if q.is_const() {
                                let msg = format!("assignment of read-only variable '{}'", name);
                                let hint = "variable was declared const";
                                if self.opts.permissive {
                                    self.diags.push(
                                        Diagnostic::warn("W0030", msg, compound_sp.clone())
                                            .with_hint(hint),
                                    );
                                } else {
                                    self.diags.push(
                                        Diagnostic::err("E0030", msg, compound_sp.clone())
                                            .with_hint(hint),
                                    );
                                }
                            }
                        }
                    }
                    let read = Box::new(lhs.clone()); // 读取当前值
                    let target_ty = target.ty();
                    let binop_ty = match target_ty {
                        Type::Ptr(_) if matches!(op, BinOp::Add | BinOp::Sub) => target_ty.clone(),
                        Type::Float | Type::Double | Type::LongDouble => target_ty.clone(),
                        // 复数复合赋值: c op= e 的中间结果类型即 c 的复数类型
                        // (C99 6.5.16.2), 窄内型 (_Complex char 等) 不得落
                        // 入整数提升回退 (int_t), 否则赋值端把复数 rvalue
                        // 误判为标量 (rax=地址被当值写入实部)
                        Type::Complex(_) | Type::Imaginary(_) => target_ty.clone(),
                        Type::Vector(_, _) => target_ty.clone(),
                        _ => {
                            // C99 6.5.17: compound assignment computes
                            // lhs op rhs then converts back to target type.
                            // For types >= int width, use target type directly
                            // to avoid spurious truncation/sign-extension.
                            if target_ty.size() >= 4 {
                                target_ty.clone()
                            } else {
                                int_t()
                            }
                        },
                    };
                    // For commutative operators on integer types, swap operands so
                    // RHS is evaluated first. This matches GCC's behavior for compound
                    // assignment: `x |= foo()` evaluates foo() before reading x, so
                    // side effects in foo() are visible when x is read.
                    // Exclude pointer/float/vector types: ptr+int has specific semantics,
                    // float addition may have different rounding, vector ops need special handling.
                    let is_integer = target_ty.is_int()
                        && !matches!(target_ty, Type::Ptr(_) | Type::Array(_, _));
                    let is_commutative = is_integer
                        && matches!(
                            op,
                            BinOp::Add | BinOp::Mul | BinOp::Or | BinOp::And | BinOp::Xor
                        );
                    let expanded = if is_commutative {
                        Expr::Binop {
                            op,
                            l: Box::new(r),
                            r: read,
                            span: self.cur.span.clone(),
                            ty: binop_ty,
                        }
                    } else {
                        Expr::Binop {
                            op,
                            l: read,
                            r: Box::new(r),
                            span: self.cur.span.clone(),
                            ty: binop_ty,
                        }
                    };
                    let assign_ty = target.ty();
                    lhs = Expr::Assign {
                        op: BinOp::Add,
                        l: Box::new(target),
                        r: Box::new(expanded),
                        span: self.cur.span.clone(),
                        ty: assign_ty,
                    };
                    continue;
                }
            }
            if self.cur.kind == TokKind::Question {
                // 三元优先级高于逗号(bp=1)。else 分支是 conditional-expression，
                // 不得用 bp=0，否则会吞掉 `_Generic(a?b:c, type: x)` 中的逗号。
                if 2 < min_bp {
                    break;
                }
                let cond = lhs;
                self.advance();
                // GNU 扩展: x ?: y 等价于 x ? x : y
                let then_ = if self.cur.kind == TokKind::Colon {
                    cond.clone()
                } else {
                    self.parse_expr()?
                };
                if !self.expect(TokKind::Colon, "':'") {
                    return None;
                }
                let else_ = self.parse_expr_bp(2)?;
                let then_ty = then_.ty();
                let else_ty = else_.ty();
                // C11 6.5.15p6：一侧是指针、另一侧是**空指针常量**时，结果类型取那个
                // 指针的类型。这一步必须做：内核的 `__is_constexpr(x)` 就是
                //     sizeof(int) == sizeof(*(8 ? ((void *)((long)(x) * 0l)) : (int *)8)))
                // （`include/linux/compiler.h:322`）—— `x` 是常量时 `(long)(x)*0l` 是值为 0
                // 整型常量表达式，`(void *)` 它就成了空指针常量，类型应取 `(int *)`，
                // `sizeof(*(…))` 才等于 `sizeof(int)`。不实现这一条时类型落在 `void *`，
                // `sizeof(void)` 按 GNU 规则是 1 ⇒ `__is_constexpr` **永远为 0**：
                // 连带后果是内核那一族 `__builtin_choose_expr(__is_constexpr(…))` 全部选
                // 错边（实测 localmodconfig 全树 2 769 条 `W0010: !__is_constexpr(…) is true`，
                // 以及 `__BF_FIELD_CHECK`/`const_true` 的静态检查整片失效）。
                let cond_ty =
                    if Self::is_null_pointer_const(&then_) && matches!(else_ty, Type::Ptr(_)) {
                        else_ty
                    } else if matches!(then_ty, Type::Ptr(_)) {
                        then_ty
                    } else if matches!(else_ty, Type::Ptr(_)) {
                        else_ty
                    } else if matches!(then_ty, Type::Vector(_, _))
                        || matches!(else_ty, Type::Vector(_, _))
                    {
                        // Vector ternary: if either branch is a vector,
                        // use the then-branch type.
                        then_ty
                    } else if then_ty == else_ty {
                        then_ty
                    } else {
                        // C11 6.5.15: ternary result type follows usual arithmetic conversions
                        Self::usual_arith_type(&then_ty, &else_ty)
                    };
                // 【死臂里定义了标号就不能折】`1 ? 1 : ({ a : 1; })` 折掉的是 else 臂，
                // 而 `a` 的定义就在那个语句表达式里，外面的 `&&a` 仍指向它 ⇒ 发射期
                // `E1103: references internal label '.Ll_f_a' which has no entry in this
                // TU's symtab`（gcc-torture 的 `compile/pr17913.c`）。折叠就发生在**解析期**，
                // 比所有 —O 档的优化器都早（`-O0` 也同样中招），所以拦网必须在这里；
                // 此内联尚未发生，「有标号」就是源标签，不必再辨内联器自造。
                let dropped_has_label = match &cond {
                    Expr::Int { v, .. } => {
                        // 条件非 0 取 then，被丢的是 else；条件为 0 反之。
                        let dropped = if *v == 0 { &then_ } else { &else_ };
                        !crate::ast_dispatch::label_defs_of_expr(dropped).is_empty()
                    },
                    _ => false,
                };
                lhs = if dropped_has_label {
                    Expr::Cond {
                        cond: Box::new(cond),
                        then_: Box::new(then_),
                        else_: Box::new(else_),
                        span: self.cur.span.clone(),
                        ty: cond_ty,
                    }
                } else if let Expr::Int { v, .. } = &cond {
                    // Constant-fold ternary: 0 ? a : b → b, non-0 ? a : b → a
                    let mut picked = if *v == 0 { else_ } else { then_ };
                    // 但折叠不能把上面算出的**条件类型**丢掉：gcc 是先按 6.5.15p6 定类型、
                    // 再取被选中的那支的值。内核 `__is_constexpr(x)` 的三元的条件就是字面量
                    // `8`，只留臂类型时折出来是 `(void *)`，`sizeof(void)` 按 GNU 规则是 1 ⇒
                    // `sizeof(int) == 1` 永远为假 ⇒ `__is_constexpr` 恒 0（实测 5 个常量位全 0，
                    // gcc 给 1）。只对「指针 ⇄ 空指针常量」这一组补类型标注：值仍是 0，
                    // 不涉表示形式转换；整型/浮点的混型折叠不动（那需要真正的值转换）。
                    if let Type::Ptr(_) = &cond_ty {
                        let picked_ty = picked.ty();
                        let arm_is_void_ptr =
                            matches!(&picked_ty, Type::Ptr(p) if matches!(p.base, Type::Void));
                        if picked_ty != cond_ty
                            && (arm_is_void_ptr || Self::is_null_pointer_const(&picked))
                        {
                            let cast_span = self.cur.span.clone();
                            picked = Expr::Cast {
                                e: Box::new(picked),
                                span: cast_span,
                                ty: cond_ty.clone(),
                            };
                        }
                    }
                    picked
                } else {
                    Expr::Cond {
                        cond: Box::new(cond),
                        then_: Box::new(then_),
                        else_: Box::new(else_),
                        span: self.cur.span.clone(),
                        ty: cond_ty,
                    }
                };
                continue;
            }
            let (op, lbp, rbp) = match self.cur.kind {
                TokKind::OrOr => (BinOp::OrOr, 4u8, 5),
                TokKind::AndAnd => (BinOp::AndAnd, 5, 6),
                TokKind::Pipe => (BinOp::Or, 6, 7),
                TokKind::Caret => (BinOp::Xor, 7, 8),
                TokKind::Amp => (BinOp::And, 8, 9),
                TokKind::EqEq => (BinOp::EqEq, 9, 10),
                TokKind::Ne => (BinOp::Ne, 9, 10),
                TokKind::Lt => (BinOp::Lt, 10, 11),
                TokKind::Gt => (BinOp::Gt, 10, 11),
                TokKind::Le => (BinOp::Le, 10, 11),
                TokKind::Ge => (BinOp::Ge, 10, 11),
                TokKind::Shl => (BinOp::Shl, 11, 12),
                TokKind::Shr => (BinOp::Shr, 11, 12),
                TokKind::Plus => (BinOp::Add, 12u8, 13),
                TokKind::Minus => (BinOp::Sub, 12, 13),
                TokKind::Star => (BinOp::Mul, 13, 14),
                TokKind::Slash => (BinOp::Div, 13, 14),
                TokKind::Percent => (BinOp::Mod, 13, 14),
                _ => break,
            };
            if lbp < min_bp {
                break;
            }
            self.advance();
            let r = self.parse_expr_bp(rbp)?;
            // 比较与逻辑运算结果恒为 int，即使操作数是浮点
            let binop_ty = {
                let lt = lhs.ty();
                let rt = r.ty();
                // 数组在表达式中自动衰减为指向首元素的指针
                // (C99 6.3.2.1.3): 除 sizeof/&/字符串字面量初始化外, 数组名
                // 在表达式上下文一律退化为 T*.  此处实现 arr+int 形式,
                // 让 libdecnumber 等库能写 `*(bcdar+1)`.
                let lt = if let Type::Array(inner, _) = &lt {
                    Type::Ptr(inner.clone())
                } else {
                    lt
                };
                let rt = if let Type::Array(inner, _) = &rt {
                    Type::Ptr(inner.clone())
                } else {
                    rt
                };
                if matches!(
                    op,
                    BinOp::EqEq
                        | BinOp::Ne
                        | BinOp::Lt
                        | BinOp::Le
                        | BinOp::Gt
                        | BinOp::Ge
                        | BinOp::AndAnd
                        | BinOp::OrOr
                ) {
                    // 向量比较 (GCC 扩展): 结果类型同向量操作数, 逐元素
                    // 比较得到全 1 / 全 0 (原实现无条件返回 int_t, 向量
                    // 比较 + ~ 触发 scalar 路径, gen_vector_unary_into_slot
                    // 不被调用 → pr110817-1: ~((V){} <= 0) 中 not 作用
                    // rax 寄存器而非内存槽, v 未被取反)
                    if matches!(&lt, Type::Vector(_, _)) {
                        lt
                    } else if matches!(&rt, Type::Vector(_, _)) {
                        rt
                    } else {
                        int_t()
                    }
                } else {
                    let is_ca = matches!(&lt, Type::Complex(_));
                    let is_cb = matches!(&rt, Type::Complex(_));
                    let is_ia = matches!(&lt, Type::Imaginary(_));
                    let is_ib = matches!(&rt, Type::Imaginary(_));
                    let is_va = matches!(&lt, Type::Vector(_, _));
                    let is_vb = matches!(&rt, Type::Vector(_, _));
                    let is_fa = matches!(
                        &lt,
                        Type::Float | Type::Double | Type::LongDouble | Type::Float128
                    );
                    let is_fb = matches!(
                        &rt,
                        Type::Float | Type::Double | Type::LongDouble | Type::Float128
                    );
                    if is_va || is_vb {
                        if is_va {
                            lt
                        } else {
                            rt
                        }
                    } else if is_ca || is_cb {
                        // 复数算术结果仍为复数 (供 Cast 等类型推导):
                        // 实型取通常算术转换的公共实型 (C11 6.3.1.8 + G.6.4.4,
                        // `_Complex float` 与 `_Complex double` → `_Complex double`,
                        // `_Complex int` 与 `float` → `_Complex float`)。旧实现按
                        // `size()` 比较内型: 任取一侧 (`Complex(Float) +
                        // Complex(Double)` 标为 `Complex(Float)`, codegen 按窄
                        // inner spill/读取宽操作数位模式错位 —— complex-6
                        // test_float: 1.0 + 2.0i 实部丢失), 且 `int` 与 `float`
                        // 同宽时把整数当候选实型 (`zf = 3 + 4*_Complex_I` 的虚部
                        // 读出 4.0f 的位模式 1082130432)。
                        let real_of = |t: &Type| -> Type {
                            match t {
                                Type::Complex(ref i) | Type::Imaginary(ref i) => i.base.clone(),
                                other => other.clone(),
                            }
                        };
                        let wider = real_of(&lt).common_real_type(&real_of(&rt));
                        Type::Complex(Box::new(wider.into()))
                    } else if is_ia || is_ib {
                        // _Imaginary 算术类型推导: 实型同样走
                        // [`Type::common_real_type`] 单一真源 (旧写法只剥
                        // `Imaginary` 不剥 `Complex`, 于是 `_Complex double op
                        // _Imaginary float` 会把 `Complex(Double)` 整个当成内型,
                        // 造出嵌套复数; 且 size() 比较把 int 与 float 判为同宽)。
                        let real_of = |t: &Type| -> Type {
                            match t {
                                Type::Complex(ref i) | Type::Imaginary(ref i) => i.base.clone(),
                                other => other.clone(),
                            }
                        };
                        let wider = real_of(&lt).common_real_type(&real_of(&rt));
                        match op {
                            BinOp::Add | BinOp::Sub if is_ia && is_ib => {
                                // imag ± imag → imag
                                Type::Imaginary(Box::new(wider.into()))
                            },
                            BinOp::Mul | BinOp::Div if is_ia && is_ib => {
                                // imag * imag → real (负), imag / imag → real
                                wider
                            },
                            BinOp::Add | BinOp::Sub => {
                                // real ± imag → complex
                                Type::Complex(Box::new(wider.into()))
                            },
                            BinOp::Mul | BinOp::Div => {
                                // real * imag → imag, real / imag → imag
                                Type::Imaginary(Box::new(wider.into()))
                            },
                            _ => wider,
                        }
                    } else if is_fa || is_fb {
                        // 标量浮点臂: 与复数/虚数推导同一口径 (任一侧浮点 →
                        // 较宽浮点族, 否则整数 usual_arith_type)。
                        lt.common_real_type(&rt)
                    } else if matches!(op, BinOp::Add | BinOp::Sub) {
                        if matches!(&lt, Type::Ptr(_)) {
                            if matches!(op, BinOp::Sub) && matches!(&rt, Type::Ptr(_)) {
                                // C11 6.5.6p9: 指针相减的结果是 `ptrdiff_t`，不是指针。
                                // 记成 `Ptr` 会让 codegen 把它当基址、把右侧真指针
                                // 乘上元素大小 —— `L->top.p - old + new` 因此生成
                                // `imul new,16`，`correctstack` 写出野指针。
                                Type::Long
                            } else {
                                lt
                            }
                        } else if matches!(op, BinOp::Add) && matches!(&rt, Type::Ptr(_)) {
                            rt
                        } else if matches!(&lt, Type::Int128 | Type::UInt128)
                            || matches!(&rt, Type::Int128 | Type::UInt128)
                        {
                            if matches!(&lt, Type::UInt128) || matches!(&rt, Type::UInt128) {
                                Type::UInt128
                            } else {
                                Type::Int128
                            }
                        } else {
                            Self::usual_arith_type(&lt, &rt)
                        }
                    } else if matches!(op, BinOp::Shl | BinOp::Shr) {
                        // C11 6.5.7: 移位运算结果类型 = 左操作数整数提升后的类型.
                        // 不使用通常算术转换 (右操作数仅为移位计数).
                        // `_Bool` 与窄整型一样按 6.3.1.1 提升到 `int`；漏掉它会让
                        // `(bool)fnptr << id` 的 Binop 类型停在 Bool，UBSan 的
                        // shift 检查随后按 1 bit 处理（内核 cgroup_init_subsys 的
                        // `have_fork_callback |= (bool)ss->fork << ss->id` 在
                        // id==8 时因此误报 shift-out-of-bounds）。
                        match &lt {
                            Type::Bool
                            | Type::Char
                            | Type::SChar
                            | Type::UChar
                            | Type::Short
                            | Type::UShort => Type::Int,
                            _ => lt,
                        }
                    } else if matches!(&lt, Type::Int128 | Type::UInt128)
                        || matches!(&rt, Type::Int128 | Type::UInt128)
                    {
                        if matches!(&lt, Type::UInt128) || matches!(&rt, Type::UInt128) {
                            Type::UInt128
                        } else {
                            Type::Int128
                        }
                    } else {
                        Self::usual_arith_type(&lt, &rt)
                    }
                }
            };
            lhs = Expr::Binop {
                op,
                l: Box::new(lhs),
                r: Box::new(r),
                span: self.cur.span.clone(),
                ty: binop_ty,
            };
        }
        Some(lhs)
    }

    fn compound_op(&self) -> Option<BinOp> {
        match self.cur.kind {
            TokKind::PlusEq => Some(BinOp::Add),
            TokKind::MinusEq => Some(BinOp::Sub),
            TokKind::StarEq => Some(BinOp::Mul),
            TokKind::SlashEq => Some(BinOp::Div),
            TokKind::PercentEq => Some(BinOp::Mod),
            TokKind::AmpEq => Some(BinOp::And),
            TokKind::PipeEq => Some(BinOp::Or),
            TokKind::CaretEq => Some(BinOp::Xor),
            TokKind::ShlEq => Some(BinOp::Shl),
            TokKind::ShrEq => Some(BinOp::Shr),
            _ => None,
        }
    }

    // 提取赋值目标: 如果 expr 是 Assign, 递归提取其目标; 否则克隆 expr
    fn assign_target(expr: &Expr) -> Expr {
        match expr {
            Expr::Assign { l, .. } => Self::assign_target(l),
            _ => expr.clone(),
        }
    }

    /// Extract the variable name from an assignment target expression.
    /// Returns Some(name) if the target is a simple identifier (possibly
    /// through deref/member chains), None otherwise.
    ///
    /// 仅对"直接对变量名赋值"且变量本身是非指针标量类型时返回 Some(name);
    /// 指针变量 (const T *p / T * const p) 通过 `*p = ...` 写所指对象时,
    /// 实际写的是堆/栈上的对象而非指针本身, 不应触发 E0030.
    /// C89 6.3.16 允许通过 const 指针写底层对象 (GCC/Clang 均如此).
    fn assign_target_name(expr: &Expr) -> Option<String> {
        match expr {
            // 仅当 lhs 是普通标量 (int/char/double/枚举等) 变量名时才返回 Some.
            // 指针 / 数组 / 结构体 / union 变量本身不触发 E0030:
            //   - `*p = ...` 的 lhs 是 Deref, 已在下方返回 None;
            //   - 但 `p = ...` (p 是指针变量本身) 也应放行, 因为内核常用
            //     `T * const p = ...; ... p = other;` 这类模式极少, 主要场景是
            //     通过指针/数组下标/成员间接写底层对象, 与 const 正确性无关.
            Expr::Ident { name, ty, .. } => {
                if matches!(ty, Type::Ptr(_) | Type::Array(_, _) | Type::Func(_, _)) {
                    None
                } else {
                    Some(name.name.clone())
                }
            },
            // For member access (.field), don't penetrate to base variable.
            // The const-ness of a struct member is determined by its own type,
            // not the base variable's qualifiers. E.g., `struct S { const char *p; } x;`
            // allows `x.p = ...` because the pointer itself is not const.
            Expr::Member { .. } => None,
            // Index and arrow also don't propagate base variable const-ness
            Expr::Index { .. } | Expr::Deref { .. } => None,
            _ => None,
        }
    }

    fn parse_unary(&mut self) -> Option<Expr> {
        let sp = self.cur.span.clone();
        // __extension__ 前缀: GNU 扩展抑制标记 (complex.h 中 _Complex_I
        // 宏展开为 (__extension__ 1.0iF)), 无运行时语义, 透传解析内层表达式
        if self.cur.kind == TokKind::Ident && self.cur.text == "__extension__" {
            self.advance();
            return self.parse_unary();
        }
        match self.cur.kind {
            TokKind::Plus => {
                self.advance();
                let e = self.parse_unary()?;
                // C11 6.3.1.1p2: 一元 +、-、~ 的操作数做**整数**提升
                // (char/short → int), 结果取提升后类型。注意 integer promotions
                // **不含 float**: `-float` 结果仍是 float (C11 6.5.3.3p1 的
                // "promoted operand" 只对整型生效)。旧实现把 Float 提升成 Double,
                // 令 `-floatvar` 被 typing 为 double, 赋值/传参时插入 cvtsd2ss,
                // 把取负处理器已翻好符号位的 float 位型再当 double(次正规)转回 0.0
                // (float32-builtin 的 -inf 即因此变 0)。故 float 保持 float。
                let ty = match e.ty().clone() {
                    Type::Char | Type::SChar | Type::UChar | Type::Short | Type::UShort => {
                        Type::Int
                    },
                    t => t,
                };
                Some(Expr::Unary {
                    op: UnOp::Plus,
                    e: Box::new(e),
                    span: sp,
                    ty,
                })
            },
            TokKind::Minus => {
                self.advance();
                let e = self.parse_unary()?;
                // 同上: 仅整数提升 (char/short → int); float 不提升 (见 Plus 注释),
                // 否则 `-floatvar` 被 typing 为 double, 取负后多余 cvtsd2ss 得 0。
                let ty = match e.ty().clone() {
                    Type::Char | Type::SChar | Type::UChar | Type::Short | Type::UShort => {
                        Type::Int
                    },
                    t => t,
                };
                Some(Expr::Unary {
                    op: UnOp::Neg,
                    e: Box::new(e),
                    span: sp,
                    ty,
                })
            },
            TokKind::Not => {
                self.advance();
                let e = self.parse_unary()?;
                Some(Expr::Unary {
                    op: UnOp::Not,
                    e: Box::new(e),
                    span: sp,
                    ty: int_t(),
                })
            },
            TokKind::Tilde => {
                self.advance();
                let e = self.parse_unary()?;
                // C 标准: ~ 的结果类型与提升后的操作数类型相同 (仅整数提升 char/short
                // → int); float 不提升 (见 Plus 注释)。
                let ty = match e.ty().clone() {
                    Type::Char | Type::SChar | Type::UChar | Type::Short | Type::UShort => {
                        Type::Int
                    },
                    t => t,
                };
                Some(Expr::Unary {
                    op: UnOp::BitNot,
                    e: Box::new(e),
                    span: sp,
                    ty,
                })
            },
            TokKind::Star => {
                self.advance();
                let e = self.parse_unary()?;
                let ty = if let Type::Ptr(inner) = &e.ty() {
                    inner.base.clone()
                } else if let Type::Array(elem, _) = &e.ty() {
                    // 数组在 `*e` 里先退化再解引用（C11 6.5.3.2p2 + 6.3.2.1p3）：`*arr`
                    // 就是首元素。旧写法只认 `Ptr`，其余一律退到 `int_t()` —— 于是
                    // `sizeof(*t)`（`t` 是函数指针数组）算成 4 而不是 8。gcc-torture 的
                    // `bcp-1.c` 用 `N(arr) = sizeof(arr)/sizeof(*arr)` 数元素，维度一旦
                    // 按初始化器推对，循环就多跑一倍 → 调到数组外 → `abort()`。
                    elem.base.clone()
                } else {
                    int_t()
                };
                Some(Expr::Deref {
                    e: Box::new(e),
                    span: sp,
                    ty,
                })
            },
            TokKind::Amp => {
                self.advance();
                let e = self.parse_unary()?;
                let ty = Type::Ptr(Box::new(e.ty().into()));
                Some(Expr::AddrOf {
                    e: Box::new(e),
                    span: sp,
                    ty,
                })
            },
            // &&label: GCC 扩展 label 地址 (词法分析器把 && 识别为 AndAnd)
            TokKind::AndAnd => {
                self.advance(); // &&
                if self.cur.kind == TokKind::Ident {
                    let label = self.parse_ident()?;
                    let ptr_ty = Type::Ptr(Box::new(Type::Void.into()));
                    Some(Expr::LabelAddr {
                        label,
                        span: sp,
                        ty: ptr_ty,
                    })
                } else {
                    self.err_here(
                        "E0001",
                        "expected label name after &&",
                        Some("use &&label for GNU label address extension"),
                    );
                    None
                }
            },
            TokKind::PlusPlus => {
                self.advance();
                let e = self.parse_unary()?;
                let ty = e.ty();
                Some(Expr::PreInc {
                    e: Box::new(e),
                    span: sp,
                    ty,
                })
            },
            TokKind::MinusMinus => {
                self.advance();
                let e = self.parse_unary()?;
                let ty = e.ty();
                Some(Expr::PreDec {
                    e: Box::new(e),
                    span: sp,
                    ty,
                })
            },
            // __real__ expr: 取复数实部 (GCC 扩展; 对标量返回自身)
            TokKind::KwReal => {
                self.advance();
                let e = self.parse_unary()?;
                let ty = match &e.ty() {
                    Type::Complex(inner) => inner.base.clone(),
                    Type::Imaginary(inner) => inner.base.clone(),
                    t => t.clone(),
                };
                Some(Expr::Real {
                    e: Box::new(e),
                    span: sp,
                    ty,
                })
            },
            // __imag__ expr: 取复数虚部 (对标量返回 0)
            TokKind::KwImag => {
                self.advance();
                let e = self.parse_unary()?;
                let ty = match &e.ty() {
                    Type::Complex(inner) => inner.base.clone(),
                    Type::Imaginary(inner) => inner.base.clone(),
                    t => t.clone(),
                };
                Some(Expr::Imag {
                    e: Box::new(e),
                    span: sp,
                    ty,
                })
            },
            TokKind::KwSizeof => {
                self.advance();
                if self.cur.kind == TokKind::LParen && self.is_peek_type_start() {
                    self.advance();
                    let mut ty = self.parse_type()?;
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    // sizeof (type){...}: C99 复合字面量作为 sizeof 操作数
                    // sizeof (struct s){1, 2} 等价于 sizeof ((struct s){1, 2})
                    if self.cur.kind == TokKind::LBrace {
                        self.advance(); // 跳过 {
                        let mut inits = Vec::new();
                        while self.cur.kind != TokKind::RBrace {
                            let item = if self.cur.kind == TokKind::Dot
                                || self.cur.kind == TokKind::LBracket
                            {
                                let designator = self.parse_designator()?;
                                if !self.expect(TokKind::Assign, "'='") {
                                    return None;
                                }
                                let value = self.parse_expr_bp(2)?;
                                InitItem::Designated { designator, value }
                            } else {
                                let e = self.parse_expr_bp(2)?;
                                InitItem::Expr(e)
                            };
                            inits.push(item);
                            if self.cur.kind == TokKind::Comma {
                                self.advance();
                            } else {
                                break;
                            }
                        }
                        if !self.expect(TokKind::RBrace, "'}'") {
                            return None;
                        }
                        // Infer array size from initializer count
                        if let Type::Array(elem, ArraySize::Const(0)) = &ty {
                            let count = inits.len();
                            ty = Type::Array(elem.clone(), ArraySize::Const(count));
                        }
                        let compound = Expr::CompoundLit {
                            ty,
                            inits,
                            span: sp.clone(),
                        };
                        Some(Expr::SizeofExpr {
                            e: Box::new(compound),
                            span: sp,
                        })
                    } else {
                        Some(Expr::SizeofTy { ty, span: sp })
                    }
                } else {
                    let e = self.parse_unary()?;
                    Some(Expr::SizeofExpr {
                        e: Box::new(e),
                        span: sp,
                    })
                }
            },
            // _Alignof(type) 或 _Alignof(expr)；GNU 拼写 __alignof__ 可省括号
            TokKind::KwAlignof => {
                // GNU 扩展: `__alignof__ expr`（不带括号）在汇编常量和
                // BUILD_BUG_ON 里很常见，例如 vhost.c:2070
                //   BUILD_BUG_ON(__alignof__ *vq->avail > VRING_AVAIL_ALIGN_SIZE);
                // 标准拼写 `_Alignof` 仍要求括号。
                let gnu_alignof = self.cur.text == "__alignof__" || self.cur.text == "__alignof";
                self.advance();
                if self.cur.kind == TokKind::LParen {
                    self.advance();
                    if self.is_type_start() {
                        let ty = self.parse_type()?;
                        if !self.expect(TokKind::RParen, "')'") {
                            return None;
                        }
                        Some(Expr::AlignofTy { ty, span: sp })
                    } else {
                        let e = self.parse_expr()?;
                        if !self.expect(TokKind::RParen, "')'") {
                            return None;
                        }
                        // __alignof__(func) where func has aligned(N) attribute:
                        // fold to the attribute value directly.  const_eval only
                        // looks at Type::align(), which has no link to the
                        // per-function func_alignments table.
                        let lit = match &e {
                            Expr::Ident { name, .. } => {
                                self.func_alignments.get(&name.name).map(|a| Expr::Int {
                                    v: *a as i128,
                                    span: sp.clone(),
                                    ty: Type::UInt,
                                })
                            },
                            _ => None,
                        };
                        Some(lit.unwrap_or_else(|| Expr::AlignofExpr {
                            e: Box::new(e),
                            span: sp,
                        }))
                    }
                } else if gnu_alignof {
                    let e = self.parse_unary()?;
                    Some(Expr::AlignofExpr {
                        e: Box::new(e),
                        span: sp,
                    })
                } else {
                    self.err_here(
                        "E0001",
                        "expected '(' after _Alignof",
                        Some("_Alignof requires parentheses: _Alignof(type)"),
                    );
                    None
                }
            },
            // __extension__: 跳过, 继续解析下一个一元表达式
            TokKind::Ident if self.cur.text == "__extension__" => {
                self.advance();
                self.parse_unary()
            },
            // _Generic(controlling_expr, type: expr, ..., default: expr): C11 泛型选择
            TokKind::Ident if self.cur.text == "_Generic" => {
                self.advance();
                if !self.expect(TokKind::LParen, "'('") {
                    return None;
                }
                // 控制表达式: 不能用 parse_expr() (会消费逗号为逗号运算符)
                // 用 bp=2 跳过逗号运算符 (bp=1), 让逗号留给 association list
                let controlling = self.parse_expr_bp(2)?;
                if !self.expect(TokKind::Comma, "','") {
                    return None;
                }
                // C11 6.5.1.1p2: 控制表达式经历 lvalue conversions (数组→指针、
                // 函数→指针) 后才与 association 类型比较。
                let ctrl_ty = match controlling.ty() {
                    Type::Array(elem, _) => {
                        // 数组左值的元素限定符：dcc 把数组声明的 const/volatile
                        // 记在 VarDecl.quals（var_quals 表）上，Array 的元素
                        // TypeNode 本身不带。C11 6.3.2.1p3 的退化结果是指向
                        // **带限定符**元素的指针，所以比较前要把变量上的
                        // const/volatile 并进元素类型；否则
                        // `static const struct packed_field_u8 f[]` 配
                        // `const struct packed_field_u8 *` 会报
                        // no matching generic selection
                        // （drivers/net/ethernet/intel/*/ice_common.c 的
                        // pack_fields；gcc 选 const 分支）。
                        let mut elem = elem.clone();
                        if let Expr::Ident { name, .. } = &controlling {
                            // 先查当前函数内可见的（局部能正确遮蔽全局），
                            // 再回退到文件作用域副本。
                            let q = self
                                .var_qual_of(&name.name)
                                .or_else(|| self.global_var_quals.get(&name.name).copied());
                            if let Some(q) = q {
                                elem.quals |= q;
                            }
                        }
                        Type::Ptr(elem)
                    },
                    Type::Func(ret, params) => Type::Ptr(Box::new(Type::Func(ret, params).into())),
                    t => t,
                };
                let debug_generic = std::env::var("DCC_DEBUG_GENERIC").is_ok();
                if debug_generic {
                    eprintln!("DEBUG-GENERIC ctrl_ty={:?} span={}:{}", ctrl_ty, sp.line, sp.col);
                }
                let mut result: Option<Expr> = None;
                let mut default_result: Option<Expr> = None;
                // 解析 association-list: type-name: expr 或 default: expr
                loop {
                    if self.cur.kind == TokKind::RParen {
                        break;
                    }
                    // default: expr
                    if (self.cur.kind == TokKind::Ident && self.cur.text == "default")
                        || self.cur.kind == TokKind::KwDefault
                    {
                        self.advance();
                        if !self.expect(TokKind::Colon, "':'") {
                            return None;
                        }
                        default_result = Some(self.parse_expr_bp(2)?);
                    } else {
                        // type-name: expr
                        let assoc_ty = self.parse_type()?;
                        if !self.expect(TokKind::Colon, "':'") {
                            return None;
                        }
                        let assoc_expr = self.parse_expr_bp(2)?;
                        // 类型匹配: 简化比较 (忽略 const/volatile 限定符)
                        if debug_generic {
                            eprintln!(
                                "DEBUG-GENERIC assoc={:?} compatible={}",
                                assoc_ty,
                                Self::types_compatible(&ctrl_ty, &assoc_ty)
                            );
                        }
                        if result.is_none() && Self::types_compatible(&ctrl_ty, &assoc_ty) {
                            result = Some(assoc_expr);
                        }
                    }
                    if self.cur.kind == TokKind::Comma {
                        self.advance();
                    }
                }
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                // 优先使用精确匹配, 否则使用 default
                let chosen = result.or(default_result);
                let sp2 = self.cur.span.clone();
                match chosen {
                    Some(e) => self.parse_postfix_suffix(e, sp2),
                    None => {
                        self.err_here(
                            "E0001",
                            "no matching generic selection",
                            Some("add a 'default' association to _Generic"),
                        );
                        None
                    },
                }
            },
            // nullptr: C23 空指针常量, 等价于 (void*)0
            TokKind::Ident if self.cur.text == "nullptr" => {
                self.advance();
                let ptr_ty = Type::Ptr(Box::new(Type::Void.into()));
                Some(Expr::Int {
                    v: 0,
                    span: sp,
                    ty: ptr_ty,
                })
            },
            // C23 true/false 关键字常量 (仅 C23 模式;
            // 非 C23 模式由 stdbool.h 宏或枚举提供)
            TokKind::Ident
                if (self.cur.text == "true" || self.cur.text == "false") && self.opts.is_c23 =>
            {
                let v = if self.cur.text == "true" { 1 } else { 0 };
                self.advance();
                Some(Expr::Int {
                    v,
                    span: sp,
                    ty: Type::Bool,
                })
            },
            // __asm__("..."): 内联汇编表达式
            TokKind::Ident
                if self.cur.text == "__asm__"
                    || self.cur.text == "__asm"
                    || self.cur.text == "asm" =>
            {
                self.advance();
                let is_volatile = self.skip_asm_qualifiers();
                self.parse_asm_expr(sp, is_volatile)
            },
            // 语句表达式: ({...})
            TokKind::LParen if self.peek.kind == TokKind::LBrace => {
                self.advance(); // (
                self.advance(); // {
                                // 语句表达式自成一个**块作用域** (gcc: "the declarations are scoped
                                // to the block")。不 push 的话块内声明落进外层作用域,
                                // `rename_shadow_var` 的 `exists_in_outer_scopes` 看不到「外层已有
                                // 同名对象」⇒ 不重命名, 两个不同对象共用一个名字。后端 var_map 按名
                                // 唯一, 内层类型会顶掉外层: 实测 kernel/fork.c 的 `this_cpu_xchg`
                                // 展开里, 外层 `TYPEOF_UNQUAL(...) pscr2_ret__` (指针) 被内层
                                // `bool pscr2_ret__` 顶成 1 字节 ⇒ 存取都走 `_Bool` 归一化, 指针值
                                // 退化成 0/1 (`alloc_thread_stack_node` 拿 1 当 vm_area 解引用)。
                self.locals.push_scope();
                // 块内局部一律取唯一名 (见 force_unique_locals): 兄弟语句表达式的
                // 同名局部本来互不相干, 后端按名索引 var_map 会把它们并成一格。
                self.force_unique_locals += 1;
                let b = self.parse_block();
                self.force_unique_locals -= 1;
                self.locals.pop_scope();
                if !self.expect(TokKind::RBrace, "'}'") {
                    return None;
                }
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                // 类型取最后一个表达式语句的类型
                let ty = b.items.last().map_or(Type::Void, |item| {
                    if let BlockItem::Stmt(Stmt::Expr { e, .. }) = item {
                        e.ty()
                    } else if let BlockItem::Stmt(Stmt::Return { val: Some(e), .. }) = item {
                        e.ty()
                    } else {
                        Type::Void
                    }
                });
                // 语句表达式后可跟后缀运算符，如 ({ ... })()
                let e = Expr::StmtExpr {
                    block: Box::new(b),
                    span: sp.clone(),
                    ty,
                };
                self.parse_postfix_suffix(e, sp)
            },
            TokKind::LParen if self.is_cast() => {
                self.advance();
                // __extension__ 作表达式前缀 (complex.h: (__extension__ 1.0iF)):
                // 后随非类型 token 时不是 cast, 按括号表达式解析
                if self.cur.kind == TokKind::Ident
                    && self.cur.text == "__extension__"
                    && !self.is_peek_type_start()
                {
                    self.advance();
                    let e = self.parse_expr()?;
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    return Some(e);
                }
                // 在 cast 中可能出现位于 type 之前的 __attribute__((...)) 修饰符,
                // 例如 (__attribute__((__vector_size__ (16))) int)x.
                // parse_type_mode 已在类型说明符中处理 __attribute__,
                // 会通过 parse_attributes 安全地消耗并跳过未知属性.
                let mut ty = self.parse_type()?;
                // 解析完类型后, 类型与 * 之间可能出现 __attribute__((...)) 修饰符与
                // 多个 * 指针, 例如内核 percpu 的
                //   (typeof(*(p)) __attribute__((force))
                //    __attribute__((address_space(0))) *)p.
                // 循环处理: 每轮先剥除 attribute 和地址空间限定符 (如 __seg_gs),
                // 然后吃掉一个 *, 直到遇到 ( 或 ).
                loop {
                    while self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
                        let attrs = self.parse_attributes();
                        // 应用 vector_size: 将基类型包装为 Vector
                        if let Some(vsize) = attrs.vector_size {
                            let elem_size = ty.size().max(1);
                            let count = vsize / elem_size;
                            ty = Type::Vector(Box::new(ty.into()), count);
                        }
                    }
                    // 跳过地址空间限定符 (如 __seg_gs), 它们出现在类型和 * 之间
                    self.skip_ptr_qualifiers();
                    if self.cur.kind == TokKind::Star {
                        self.advance();
                        self.skip_ptr_qualifiers();
                        ty = Type::Ptr(Box::new(ty.into()));
                        continue;
                    }
                    break;
                }
                // 函数指针强制转换: (type (*)(params))expr
                // 嵌套函数指针 cast: (type (*(*)(inner_params))(outer_params))expr
                // 解析完类型后, 检查是否是 (* 模式
                if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Star {
                    self.advance(); // (
                    self.advance(); // *
                    while matches!(
                        self.cur.kind,
                        TokKind::KwConst | TokKind::KwVolatile | TokKind::KwRestrict
                    ) {
                        self.advance();
                    }
                    // 收集括号内的多级指针: (**), (***) 等
                    // 第一颗 * 已消费, 这里继续收集后续 *
                    let mut ptr_depth: usize = 1;
                    while self.cur.kind == TokKind::Star {
                        self.advance();
                        while matches!(
                            self.cur.kind,
                            TokKind::KwConst | TokKind::KwVolatile | TokKind::KwRestrict
                        ) {
                            self.advance();
                        }
                        ptr_depth += 1;
                    }
                    // 嵌套函数指针 cast: 在 (* 之后又遇到 (*, 即 (*(*)(inner))(outer)
                    if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Star {
                        self.advance(); // 内层 (
                        self.advance(); // 内层 *
                                        // 跳过限定符
                        while matches!(
                            self.cur.kind,
                            TokKind::KwConst | TokKind::KwVolatile | TokKind::KwRestrict
                        ) {
                            self.advance();
                        }
                        // 跳过内层名字 (无名 cast 时无名字, 直接 )
                        if self.cur.kind == TokKind::Ident {
                            self.advance();
                        }
                        if !self.expect(TokKind::RParen, "')'") {
                            return None;
                        }
                        // 内层参数列表: (inner_params)
                        let inner_params = if self.cur.kind == TokKind::LParen {
                            self.advance();
                            let ps = self.parse_params()?;
                            if !self.expect(TokKind::RParen, "')'") {
                                return None;
                            }
                            ps
                        } else {
                            vec![]
                        };
                        // 内层函数类型: Func(ty, inner_params)
                        let inner_func_ty = Type::Func(
                            Box::new(ty.into()),
                            inner_params.iter().map(|p| p.ty.clone().into()).collect(),
                        );
                        // 关闭外层 (* 的 )
                        if !self.expect(TokKind::RParen, "')'") {
                            return None;
                        }
                        // 外层参数列表: (outer_params)
                        let outer_params = if self.cur.kind == TokKind::LParen {
                            self.advance();
                            let ps = self.parse_params()?;
                            if !self.expect(TokKind::RParen, "')'") {
                                return None;
                            }
                            ps
                        } else {
                            vec![]
                        };
                        // 最终类型: Ptr(Func(Ptr(inner_func_ty), outer_params))
                        let inner_ptr_ty = Type::Ptr(Box::new(inner_func_ty.into()));
                        let outer_func_ty = Type::Func(
                            Box::new(inner_ptr_ty.into()),
                            outer_params.iter().map(|p| p.ty.clone().into()).collect(),
                        );
                        let ty = Type::Ptr(Box::new(outer_func_ty.into()));
                        if !self.expect(TokKind::RParen, "')'") {
                            return None;
                        }
                        let e = self.parse_unary()?;
                        return Some(Expr::Cast {
                            ty,
                            e: Box::new(e),
                            span: sp,
                        });
                    }
                    // 简单函数指针 cast: (type (*)(params))expr
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    if self.cur.kind == TokKind::LParen {
                        self.advance();
                        let _params = self.parse_params()?;
                        if !self.expect(TokKind::RParen, "')'") {
                            return None;
                        }
                    }
                    // 按 ptr_depth 包裹指针: (**)(params) -> Ptr(Ptr(Func(...)))
                    let mut wrapped: Type = ty;
                    for _ in 0..ptr_depth {
                        wrapped = Type::Ptr(Box::new(wrapped.into()));
                    }
                    let ty = wrapped;
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    let e = self.parse_unary()?;
                    return Some(Expr::Cast {
                        ty,
                        e: Box::new(e),
                        span: sp,
                    });
                }
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                // (type){...} 被 is_cast() 拦截, 但实际是复合字面量而非 cast
                if self.cur.kind == TokKind::LBrace {
                    self.advance(); // 跳过 {
                    let mut inits = Vec::new();
                    while self.cur.kind != TokKind::RBrace {
                        let item = if self.cur.kind == TokKind::Dot
                            || self.cur.kind == TokKind::LBracket
                        {
                            let designator = self.parse_designator()?;
                            if !self.expect(TokKind::Assign, "'='") {
                                return None;
                            }
                            let value = self.parse_expr_bp(2)?;
                            InitItem::Designated { designator, value }
                        } else if self.cur.kind == TokKind::Ident
                            && self.peek.kind == TokKind::Colon
                        {
                            // GNU 旧式指定初始化器: field: value (等价于 .field = value)
                            let field_name = self.cur.text.clone();
                            let field_span = self.cur.span.clone();
                            self.advance(); // ident
                            self.advance(); // :
                            let value = self.parse_expr_bp(2)?;
                            InitItem::Designated {
                                designator: Designator::Field(Ident {
                                    name: field_name,
                                    span: field_span,
                                }),
                                value,
                            }
                        } else {
                            let e = self.parse_expr_bp(2)?;
                            InitItem::Expr(e)
                        };
                        inits.push(item);
                        if self.cur.kind == TokKind::Comma {
                            self.advance();
                        } else {
                            break;
                        }
                    }
                    if !self.expect(TokKind::RBrace, "'}'") {
                        return None;
                    }
                    // Infer array size from initializer count for compound
                    // literals: (int[]){1,2,3} → int[3]
                    if let Type::Array(elem, ArraySize::Const(0)) = &ty {
                        let count = inits.len();
                        ty = Type::Array(elem.clone(), ArraySize::Const(count));
                    }
                    let compound = Expr::CompoundLit {
                        ty,
                        inits,
                        span: sp.clone(),
                    };
                    // 复合字面量后可跟后缀运算符: (int[]){0,1,2}[i]
                    return self.parse_postfix_suffix(compound, sp);
                }
                let e = self.parse_unary()?;
                // 严格类型检查: 整数截断 / 整数↔指针转换
                let src_ty = e.ty();
                if let Some(diag) = self.check_strict_conversion(&src_ty, &ty, sp.clone()) {
                    self.diags.push(diag);
                }
                Some(self.desugar_cast_to_union(ty, e, sp))
            },
            // 函数指针强制转换: 当 is_cast() 未检测到时, 尝试解析 (type (*...))expr
            TokKind::LParen
                if matches!(
                    self.peek.kind,
                    TokKind::KwInt
                        | TokKind::KwChar
                        | TokKind::KwLong
                        | TokKind::KwVoid
                        | TokKind::KwShort
                        | TokKind::KwUnsigned
                        | TokKind::KwSigned
                        | TokKind::KwFloat
                        | TokKind::KwDouble
                        | TokKind::KwStruct
                        | TokKind::KwUnion
                        | TokKind::KwEnum
                        | TokKind::KwInt128
                        | TokKind::KwUInt128
                ) =>
            {
                // 推测性解析: 保存状态, 尝试解析为函数指针cast
                let saved_cur = self.cur.clone();
                let saved_peek = self.peek.clone();
                self.advance(); // (
                if let Some(ty) = self.parse_type() {
                    if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Star {
                        self.advance(); // (
                        self.advance(); // *
                        while matches!(
                            self.cur.kind,
                            TokKind::KwConst | TokKind::KwVolatile | TokKind::KwRestrict
                        ) || (self.cur.kind == TokKind::Ident
                            && self.cur.text == "_ms_restrict")
                        {
                            self.advance();
                        }
                        if self.cur.kind == TokKind::RParen {
                            self.advance(); // )
                            if self.cur.kind == TokKind::LParen {
                                self.advance();
                                let _params = self.parse_params();
                                if self.cur.kind == TokKind::RParen {
                                    self.advance();
                                    if self.cur.kind == TokKind::RParen {
                                        self.advance();
                                        let ty = Type::Ptr(Box::new(ty.into()));
                                        let e = self.parse_unary()?;
                                        return Some(Expr::Cast {
                                            ty,
                                            e: Box::new(e),
                                            span: sp,
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
                // 不是函数指针cast, 恢复并作为普通括号表达式
                self.cur = saved_cur;
                self.peek = saved_peek;
                let e = self.parse_expr()?;
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                Some(e)
            },
            _ => self.parse_postfix(),
        }
    }

    /// GNU/标准类型说明符起始（用于 is_cast / typeof 等）
    fn is_type_specifier_ident(
        text: &str,
        typedefs: &std::collections::HashMap<String, Type>,
        is_c23: bool,
    ) -> bool {
        typedefs.contains_key(text)
            // bool: 始终识别为类型说明符 (C23 关键字, 但 gnu11 下也广泛使用)
            || matches!(text, "bool")
            // C23 关键字 (仅 C23 模式)
            || (is_c23 && matches!(text, "typeof_unqual" | "alignas" | "thread_local"))
            || matches!(
                text,
                "typeof" | "__typeof__" | "__typeof" | "__auto_type" | "_Atomic" | "__extension__"
                    | "constexpr" | "_BitInt" | "_Noreturn" | "_Thread_local" | "__thread"
                    | "__builtin_va_list"
                    | "_Float16" | "_Float32" | "_Float32x" | "_Float64" | "_Float64x"
                    | "_Float128" | "_Float128x"
                    // GNU 扩展浮点关键字: __float80 (x86 的 80-bit 扩展格式,
                    // 等同 long double) 与 __float128 (binary128)。
                    | "__float80" | "__float128" | "__float128x"
                    | "_ms_restrict" | "__declspec" | "__pragma" | "_Pragma"
            )
    }

    fn is_cast(&self) -> bool {
        if self.cur.kind != TokKind::LParen {
            return false;
        }
        matches!(
            self.peek.kind,
            TokKind::KwInt
                | TokKind::KwChar
                | TokKind::KwLong
                | TokKind::KwVoid
                | TokKind::KwShort
                | TokKind::KwUnsigned
                | TokKind::KwSigned
                | TokKind::KwFloat
                | TokKind::KwDouble
                | TokKind::KwStruct
                | TokKind::KwUnion
                | TokKind::KwEnum
                | TokKind::KwConst
                | TokKind::KwVolatile
                | TokKind::KwAtomic
                | TokKind::KwFract
                | TokKind::KwAccum
                | TokKind::KwBool
                | TokKind::KwChar8
                | TokKind::KwChar16
                | TokKind::KwChar32
                | TokKind::KwInt128
                | TokKind::KwUInt128
                | TokKind::KwComplex
                | TokKind::KwImaginary
        ) || (self.peek.kind == TokKind::Ident
            // 局部变量遮蔽 typedef 时不应视为 cast
            // (如 `int macro = ...; (macro ? ... : 0)` 中 macro 是变量非类型)
            && !self.locals.contains_key(&self.peek.text)
            && (Self::is_type_specifier_ident(&self.peek.text, &self.typedefs, self.opts.is_c23)
                || self.peek.text == "__attribute__"
                || self.peek.text == "__vector_size__"))
    }

    fn parse_postfix(&mut self) -> Option<Expr> {
        let sp = self.cur.span.clone();
        let e = self.parse_primary()?;
        self.parse_postfix_suffix(e, sp)
    }

    /// 解析已得表达式上的后缀运算符（调用、下标、成员访问等）
    fn parse_postfix_suffix(&mut self, mut e: Expr, sp: Span) -> Option<Expr> {
        loop {
            match self.cur.kind {
                TokKind::LParen => {
                    // 函数调用: 支持标识符和函数指针表达式
                    let callee_expr = e.clone();
                    self.advance();
                    // __builtin_va_arg(ap, type): 第二个参数是类型名
                    if let Expr::Ident { name, .. } = &callee_expr {
                        if name.name == "__builtin_va_arg" {
                            let va_arg_span = name.span.clone();
                            let ap = self.parse_expr_bp(2)?;
                            if !self.expect(TokKind::Comma, "','") {
                                return None;
                            }
                            let arg_ty = self.parse_type()?;
                            if !self.expect(TokKind::RParen, "')'") {
                                return None;
                            }
                            e = Expr::VaArg {
                                ap: Box::new(ap),
                                ty: arg_ty,
                                span: va_arg_span,
                            };
                            continue;
                        }
                        // __builtin_va_arg_pack(): 空参数列表, 作为最后一个实参转发当前函数全部变参
                        if name.name == "__builtin_va_arg_pack" {
                            let span_pack = name.span.clone();
                            if !self.expect(TokKind::RParen, "')'") {
                                return None;
                            }
                            e = Expr::VaArgPack {
                                span: span_pack,
                                ty: int_t(),
                            };
                            continue;
                        }
                        // __builtin_types_compatible_p(type1, type2): 编译期类型比较
                        if name.name == "__builtin_types_compatible_p" {
                            let ty1 = self.parse_type()?;
                            if !self.expect(TokKind::Comma, "','") {
                                return None;
                            }
                            let ty2 = self.parse_type()?;
                            if !self.expect(TokKind::RParen, "')'") {
                                return None;
                            }
                            // 解析 typedef 别名以比较真实类型
                            let ty1 = if let Type::Named(ref n) = ty1 {
                                self.typedefs.get(n).cloned().unwrap_or(ty1)
                            } else {
                                ty1
                            };
                            let ty2 = if let Type::Named(ref n) = ty2 {
                                self.typedefs.get(n).cloned().unwrap_or(ty2)
                            } else {
                                ty2
                            };
                            let v = if Self::types_compatible(&ty1, &ty2) { 1 } else { 0 };
                            e = Expr::Int {
                                v: v as i128,
                                span: sp.clone(),
                                ty: int_t(),
                            };
                            continue;
                        }
                        // __builtin_choose_expr(cond, expr1, expr2): 编译期条件选择
                        if name.name == "__builtin_choose_expr" {
                            let cond = self.parse_expr_bp(2)?;
                            if !self.expect(TokKind::Comma, "','") {
                                return None;
                            }
                            let expr1 = self.parse_expr_bp(2)?;
                            if !self.expect(TokKind::Comma, "','") {
                                return None;
                            }
                            let expr2 = self.parse_expr_bp(2)?;
                            if !self.expect(TokKind::RParen, "')'") {
                                return None;
                            }
                            let chosen = match const_eval::eval(&cond) {
                                Ok(v) if v != 0 => expr1,
                                Ok(_) => expr2,
                                Err(_) => {
                                    self.diags.push(Diagnostic::err(
                                        "E0013",
                                        "__builtin_choose_expr condition is not constant",
                                        sp.clone(),
                                    ));
                                    expr2
                                },
                            };
                            e = chosen;
                            continue;
                        }
                        // __builtin_tgmath(funcs..., args...): 类型泛型分派。
                        // glibc 的 <tgmath.h> 把每个数学宏都展开成本内建
                        // （如 sqrt(x) → __builtin_tgmath(sqrtf, sqrt,
                        // sqrtl, __builtin_sqrtf128, x)）；不实现它连
                        // `#include <tgmath.h>` 的普通用例都过不了。
                        // 按尾部实参合成的“选择类型”在候选里挑参数类型匹配的
                        // 那个，退化成对它的普通调用。
                        if name.name == "__builtin_tgmath" {
                            let mut targs: Vec<Expr> = Vec::new();
                            if self.cur.kind != TokKind::RParen {
                                loop {
                                    targs.push(self.parse_expr_bp(2)?);
                                    if self.cur.kind == TokKind::Comma {
                                        self.advance();
                                        continue;
                                    }
                                    break;
                                }
                            }
                            if !self.expect(TokKind::RParen, "')'") {
                                return None;
                            }
                            e = self.lower_builtin_tgmath(targs, sp.clone());
                            continue;
                        }
                        // __builtin_constant_p(expr): 只判断，不执行参数。
                        if name.name == "__builtin_constant_p" {
                            let arg = self.parse_expr_bp(2)?;
                            if !self.expect(TokKind::RParen, "')'") {
                                return None;
                            }
                            if const_eval::is_constant(&arg) {
                                e = Expr::Int {
                                    v: 1,
                                    span: sp.clone(),
                                    ty: int_t(),
                                };
                            } else {
                                // 不急切折 0: 保留调用, 交给 IPA modref (若实参被证明
                                // 不会改写则折 1) / SCCP / 后端兜底 (折 0)。与
                                // __builtin_expect 的"parser 不折"政策一致。
                                e = Expr::Call {
                                    callee: Box::new(callee_expr.clone()),
                                    args: vec![arg],
                                    span: sp.clone(),
                                    ty: int_t(),
                                };
                            }
                            continue;
                        }
                        // __builtin_object_size / __builtin_dynamic_object_size(ptr, type):
                        // 编译期对象大小。两个名字同型（返回 size_t），dcc 在解析期就折成常量
                        // （内核把它用在 `if (p_size != SIZE_MAX)` 之类的常量比较里）。
                        //
                        // 未知时按 `type & 2` 取值：mode 0/1 → `(size_t)-1`，mode 2/3 → 0。
                        // 不能用 `unwrap_or(-1)` 对所有 mode 一律答 -1，也不能把不完整数组
                        // 当成大小 0（`clear_bss()` 的 `memset(__bss_start, …)` 撞的就是后者）。
                        if name.name == "__builtin_object_size"
                            || name.name == "__builtin_dynamic_object_size"
                        {
                            let ptr = self.parse_expr_bp(2)?;
                            if !self.expect(TokKind::Comma, "','") {
                                return None;
                            }
                            let type_arg = self.parse_expr_bp(2)?;
                            if !self.expect(TokKind::RParen, "')'") {
                                return None;
                            }
                            let mode = const_eval::eval(&type_arg).unwrap_or(0);
                            let size = const_eval::object_size_value(&ptr, mode);
                            // 声明的返回类型是 size_t（见 builtin_return_type 的
                            // `__builtin_object_size | __builtin_dynamic_object_size` 分支）：
                            // 折叠结果必须同型，否则 `%zu` / 64 位比较会把 SIZE_MAX 截断成
                            // 0x00000000FFFFFFFF。
                            e = Expr::Int {
                                v: size,
                                span: sp.clone(),
                                ty: Type::ULong,
                            };
                            continue;
                        }
                        // __builtin_FILE / __builtin_LINE / __builtin_FUNCTION /
                        // __builtin_FUNCSIG: 编译期折叠为常量 (按 GCC 行为)。
                        if name.name == "__builtin_FILE" {
                            if !self.expect(TokKind::RParen, "')'") {
                                return None;
                            }
                            let file_str = &*self.cur.span.file;
                            let mut data = file_str.as_bytes().to_vec();
                            data.push(0);
                            e = Expr::String {
                                data,
                                span: sp.clone(),
                                ty: Type::Ptr(Box::new(Type::Char.into())),
                            };
                            continue;
                        }
                        if name.name == "__builtin_LINE" {
                            if !self.expect(TokKind::RParen, "')'") {
                                return None;
                            }
                            e = Expr::Int {
                                v: self.cur.span.line.max(1) as i128,
                                span: sp.clone(),
                                ty: int_t(),
                            };
                            continue;
                        }
                        if name.name == "__builtin_FUNCTION"
                            || name.name == "__builtin_FUNCSIG"
                            || name.name == "__builtin_PRETTY_FUNCTION"
                        {
                            if !self.expect(TokKind::RParen, "')'") {
                                return None;
                            }
                            // 函数外: GCC 返回空串; 函数内: 返回函数名
                            let name_str = self.current_function.clone().unwrap_or_default();
                            let mut data = name_str.into_bytes();
                            data.push(0);
                            e = Expr::String {
                                data,
                                span: sp.clone(),
                                ty: Type::Ptr(Box::new(Type::Char.into())),
                            };
                            continue;
                        }
                        // __builtin_classify_type(type-or-expr): GCC type classification.
                        // Values are the ones host GCC actually returns, measured with
                        // `__builtin_classify_type(<expr of that type>)`:
                        //   1=integer/_Bool/enum, 4=void, 5=pointer, 8=real float,
                        //   9=complex, 12=struct, 13=union, 14=array, -1=vector.
                        // The type-name argument form (`classify_type(int)`) is a dcc
                        // extension: host GCC rejects it, so it returns the same code
                        // the expression form returns for that type.
                        // GCC's documented legacy table (2=real float, 6=record) is NOT
                        // what current GCC emits; c-torture 20040709-{1,2}.c gate on
                        // `classify_type(l) == 8` for long double, which confirms 8.
                        // GCC accepts both type names and expressions.
                        if name.name == "__builtin_classify_type" {
                            let ty = if self.is_type_start() {
                                // Try parsing as a type
                                self.parse_type()?
                            } else {
                                // Parse as expression and get its type
                                let expr = self.parse_expr_bp(2)?;
                                expr.ty()
                            };
                            if !self.expect(TokKind::RParen, "')'") {
                                return None;
                            }
                            // 若仍为 Type::Named, 查 typedef 映射以获得真实类型
                            let ty = if let Type::Named(ref n) = ty {
                                self.typedefs.get(n).cloned().unwrap_or(ty)
                            } else {
                                ty
                            };
                            // __builtin_classify_type: host GCC's classification codes,
                            // measured against the local GCC (see the block comment at
                            // the top of this arm for the table and its provenance).
                            let class = match ty {
                                Type::Bool
                                | Type::Char
                                | Type::SChar
                                | Type::UChar
                                | Type::Char8
                                | Type::Char16
                                | Type::Char32
                                | Type::Short
                                | Type::UShort
                                | Type::Int
                                | Type::UInt
                                | Type::Long
                                | Type::ULong
                                | Type::LongLong
                                | Type::ULongLong
                                | Type::Int128
                                | Type::UInt128
                                | Type::Fract
                                | Type::Accum
                                | Type::Enum(_, _, _) => 1,
                                Type::Ptr(_) => 5,
                                Type::Void => 4,
                                Type::Struct(_, _, _, _, _) => 12,
                                Type::Union(_, _, _, _, _) => 13,
                                Type::Array(_, _) => 14,
                                Type::Func(_, _) => 7,
                                Type::Float | Type::Double | Type::LongDouble | Type::Float128 => 8,
                                Type::Complex(_) | Type::Imaginary(_) => 9,
                                Type::Vector(_, _) => -1,
                                Type::Atomic(_) | Type::Named(_) => 4,
                            };
                            e = Expr::Int {
                                v: class,
                                span: sp.clone(),
                                ty: int_t(),
                            };
                            continue;
                        }
                        // __builtin_offsetof(type, member): 结构体成员偏移
                        if name.name == "__builtin_offsetof" {
                            let base_ty = self.parse_type()?;
                            if !self.expect(TokKind::Comma, "','") {
                                return None;
                            }
                            // 解析成员设计器: field, field.sub, field[idx].sub 等
                            let mut member = String::new();
                            let mut indices: Vec<Expr> = Vec::new();
                            if self.cur.kind == TokKind::Ident {
                                member = self.cur.text.clone();
                                self.advance();
                            }
                            // 支持 .field 和 [expr] 后缀
                            loop {
                                if self.cur.kind == TokKind::Dot {
                                    self.advance();
                                    if self.cur.kind == TokKind::Ident {
                                        member.push('.');
                                        member.push_str(&self.cur.text);
                                        self.advance();
                                    }
                                } else if self.cur.kind == TokKind::LBracket {
                                    self.advance();
                                    let idx_expr = self.parse_expr_bp(2);
                                    if self.cur.kind == TokKind::RBracket {
                                        self.advance();
                                    }
                                    if let Some(idx) = idx_expr {
                                        // 保留常量下标文本以便 compute_offset 计算偏移
                                        member.push('[');
                                        if let Ok(v) = const_eval::eval(&idx) {
                                            member.push_str(&v.to_string());
                                        } else {
                                            member.push('?');
                                        }
                                        member.push(']');
                                        indices.push(idx);
                                    }
                                } else {
                                    break;
                                }
                            }
                            if !self.expect(TokKind::RParen, "')'") {
                                return None;
                            }
                            e = Expr::Offsetof {
                                ty: base_ty,
                                member,
                                indices: indices.into_iter().map(Box::new).collect(),
                                span: sp.clone(),
                                result_ty: int_t(),
                            };
                            continue;
                        }
                        // __builtin_strlen(s): 字符串字面量编译期求值
                        // 只对 String 字面量做折叠; 其它情况正常 Call
                        if name.name == "__builtin_strlen" {
                            if let TokKind::StringLit = self.cur.kind {
                                let mut data = parse_str(&self.cur.text);
                                self.advance();
                                while self.cur.kind == TokKind::StringLit {
                                    let more = parse_str(&self.cur.text);
                                    data.extend(more);
                                    self.advance();
                                }
                                if self.expect(TokKind::RParen, "')'") {
                                    // 末尾 NUL 不计入长度
                                    let len = data.len();
                                    e = Expr::Int {
                                        v: len as i128,
                                        span: sp.clone(),
                                        ty: int_t(),
                                    };
                                    continue;
                                }
                            }
                        }
                        // __builtin_abs/__builtin_labs/__builtin_llabs:
                        // 整型字面量编译期求值
                        if matches!(
                            name.name.as_str(),
                            "__builtin_abs" | "__builtin_labs" | "__builtin_llabs"
                        ) {
                            if let TokKind::Number = self.cur.kind {
                                // 先折再吃 token：折不动时必须把 Number 原样留在流里交给
                                // 普通调用路径。旧写法先 `advance()` + `expect(')')` 再折，
                                // 折空时 `;` 就成了表达式开头（E0006，附带修复）。
                                if let Some(v) = crate::const_eval::eval_int_lit(&self.cur.text) {
                                    self.advance();
                                    if self.expect(TokKind::RParen, "')'") {
                                        let r = v.wrapping_abs();
                                        e = Expr::Int {
                                            v: r,
                                            span: sp.clone(),
                                            ty: int_t(),
                                        };
                                        continue;
                                    }
                                }
                            }
                        }
                        // __builtin_bswap16/32/64/128: 字节序反转 (编译期)
                        if matches!(
                            name.name.as_str(),
                            "__builtin_bswap16"
                                | "__builtin_bswap32"
                                | "__builtin_bswap64"
                                | "__builtin_bswap128"
                        ) {
                            if let TokKind::Number = self.cur.kind {
                                // 先折再吃 token（同 __builtin_abs 臂）：折不动就把
                                // Number 原样留给普通调用路径。
                                if let Some(v) = crate::const_eval::eval_int_lit(&self.cur.text) {
                                    self.advance();
                                    if self.expect(TokKind::RParen, "')'") {
                                        let bits: u128 = v as u128;
                                        let result = match name.name.as_str() {
                                            "__builtin_bswap16" => {
                                                (bits as u16).swap_bytes() as i128
                                            },
                                            "__builtin_bswap32" => {
                                                (bits as u32).swap_bytes() as i128
                                            },
                                            "__builtin_bswap128" => bits.swap_bytes() as i128,
                                            _ => (bits as u64).swap_bytes() as i128,
                                        };
                                        // 折叠结果类型必须与内建返回类型一致:
                                        // 统一标 int 会在赋值时把 bswap64/128 的
                                        // 高位 (及 128 位结果) 截掉。
                                        let rty = match name.name.as_str() {
                                            "__builtin_bswap16" | "__builtin_bswap32" => Type::UInt,
                                            "__builtin_bswap128" => Type::UInt128,
                                            _ => Type::ULong,
                                        };
                                        e = Expr::Int {
                                            v: result,
                                            span: sp.clone(),
                                            ty: rty,
                                        };
                                        continue;
                                    }
                                }
                            }
                        }
                        // __builtin_expect / __builtin_expect_with_probability:
                        // 不再在 parser 层做折叠。旧实现用 advance() 跳过 hint
                        // 参数, 会把 hint 里的 side effect (如 z++) 直接丢掉
                        // (pr85156)。统一交给 codegen 的 gen_builtin 处理,
                        // 那里会先发射 args[1] 的 side effect, 再发射 args[0]
                        // 作为返回值, 语义与 GCC 一致。
                        // __builtin_popcount / __builtin_popcountl / __builtin_popcountll
                        if matches!(
                            name.name.as_str(),
                            "__builtin_popcount" | "__builtin_popcountl" | "__builtin_popcountll"
                        ) {
                            if let TokKind::Number = self.cur.kind {
                                let lit = self.cur.text.clone();
                                // 先尝试常量折叠, 失败则回退到普通函数调用
                                if let Some(v) = crate::const_eval::eval_int_lit(&lit) {
                                    // 保存状态, 以便回退
                                    let saved_cur = self.cur.clone();
                                    let saved_peek = self.peek.clone();
                                    let saved_pos = self.lex.pos;
                                    let saved_line = self.lex.line;
                                    let saved_col = self.lex.col;
                                    self.advance();
                                    if self.expect(TokKind::RParen, "')'") {
                                        let n = if v >= 0 { v as u64 } else { !v as u64 };
                                        e = Expr::Int {
                                            v: n.count_ones() as i128,
                                            span: sp.clone(),
                                            ty: int_t(),
                                        };
                                        continue;
                                    }
                                    // 期望 ) 失败, 恢复状态
                                    self.cur = saved_cur;
                                    self.peek = saved_peek;
                                    self.lex.pos = saved_pos;
                                    self.lex.line = saved_line;
                                    self.lex.col = saved_col;
                                }
                            }
                        }
                    }
                    // __builtin_convertvector(expr, type): 第二个实参是**类型名**
                    // （GCC / clang 扩展），不是表达式。普通实参循环把它当表达式
                    // 解析，于是在 `__attribute__` 处报 "expected ')'" 并把
                    // `vector_size` 当隐式函数（torture/pr123144.c）。
                    // 目标类型存进第二个「实参」占位（Expr::Int 的 ty）—— codegen
                    // 只读它的 `.ty()`，常量占位不产生任何副作用。
                    if matches!(&callee_expr, Expr::Ident { name, .. } if name.name == "__builtin_convertvector")
                    {
                        let src = self.parse_expr_bp(2)?;
                        if !self.expect(TokKind::Comma, "','") {
                            return None;
                        }
                        let mut dst_ty = self.parse_type()?;
                        // 宏 `BS_VEC(type, n)` 展开后属性跟在类型名之后；
                        // `parse_type()` 不消费它，按 typedef 声明路径的做法
                        // 在此独立应用 vector_size。
                        if self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
                            let attrs = self.parse_attributes();
                            if let Some(vsize) = attrs.vector_size {
                                let elem_size = dst_ty.size().max(1);
                                dst_ty = Type::Vector(Box::new(dst_ty.into()), vsize / elem_size);
                            }
                        }
                        if !self.expect(TokKind::RParen, "')'") {
                            return None;
                        }
                        let ty = dst_ty.clone();
                        e = Expr::Call {
                            callee: Box::new(callee_expr),
                            args: vec![
                                src,
                                Expr::Int {
                                    v: 0,
                                    span: sp.clone(),
                                    ty: dst_ty,
                                },
                            ],
                            span: sp.clone(),
                            ty,
                        };
                        continue;
                    }
                    let mut args = vec![];
                    if self.cur.kind != TokKind::RParen {
                        loop {
                            args.push(self.parse_expr_bp(2)?);
                            if self.cur.kind == TokKind::Comma {
                                self.advance();
                                continue;
                            }
                            break;
                        }
                    }
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    if let Expr::Ident { name, .. } = &callee_expr {
                        self.note_implicit_function_call(name);
                    }
                    let mut call_ty = self.call_result_type(&callee_expr);
                    // __builtin_complex(re, im): 复数构造器 (GCC)。
                    // dcc 没有这个内建的 codegen / ConstValue 通道, 但它本质是
                    // 「两个标量 → 一个复数」的纯构造: 两实参都是浮点常量时直接
                    // 脱糖成 ComplexLit, 静态初值与运行期都走既有的 ComplexLit
                    // 通道 (gcc-dg torture/floatn-complex.h 的
                    // `volatile _Complex _Float32x d = __builtin_complex(2.0f32x, 3.0f32x)`)。
                    // 非常量实参保留 Call 形态, 但结果类型必须是 _Complex<实参类型>
                    // —— 否则右值按 int 转换, 复数分量全错。
                    if let Expr::Ident { name, .. } = &callee_expr {
                        if name.name == "__builtin_complex" && args.len() == 2 {
                            let inner = match args[0].ty() {
                                t @ (Type::Float | Type::Double | Type::LongDouble) => t,
                                _ => Type::Double,
                            };
                            let cty = Type::Complex(Box::new(inner.into()));
                            let as_fc = |e: &Expr| match const_eval::eval_full(e, false) {
                                Ok(crate::const_eval::ConstValue::Float(f)) => Some(f),
                                _ => None,
                            };
                            if let (Some(real), Some(imag)) = (as_fc(&args[0]), as_fc(&args[1])) {
                                e = Expr::ComplexLit {
                                    real,
                                    imag,
                                    span: sp.clone(),
                                    ty: cty,
                                };
                                continue;
                            }
                            e = Expr::Call {
                                callee: Box::new(callee_expr),
                                args,
                                span: sp.clone(),
                                ty: cty,
                            };
                            continue;
                        }
                    }
                    // __builtin_shufflevector(a, b, i0..iN-1) / __builtin_shuffle(v[, v2], mask):
                    // 结果类型完全由实参形状决定，而 `call_result_type` 拿不到 args，
                    // 只能先回 int。int 让赋值/初始化按 4 字节标量搬运，向量其余
                    // 字节保留栈上残值（torture/builtin-shufflevector-pr123156.c 的
                    // 256 字节结果实测读出 0x7bf90be08ab0 而非 0x200）。按 clang/GCC
                    // 判据补回真实向量类型：
                    //   shufflevector: 元素型 = a 的元素型，元素数 = 下标实参个数
                    //   shuffle:       元素型 = a 的元素型，元素数 = mask 的元素数
                    if let Expr::Ident { name, .. } = &callee_expr {
                        let is_sv = name.name == "__builtin_shufflevector";
                        let is_sh = name.name == "__builtin_shuffle";
                        if (is_sv || is_sh) && args.len() >= 2 {
                            if let Type::Vector(elem, _) = args[0].ty() {
                                let n = if is_sv {
                                    args.len() - 2
                                } else {
                                    match args[args.len() - 1].ty() {
                                        Type::Vector(_, mn) => mn,
                                        _ => args.len() - 2,
                                    }
                                };
                                if n > 0 {
                                    call_ty = Type::Vector(elem, n);
                                }
                            }
                        }
                    }
                    // 结果类型 = 首参数类型的一族（"类型与值一起原样传出"）。
                    // `call_result_type` 只看得到 callee，拿不到实参，所以在这里补：
                    //   * `__builtin_assoc_barrier(x)`：阻止重排的透明障碍，语义就是 x；
                    //   * `__builtin_stdc_rotate_left/right(x, n)`：C23 泛型循环移位，
                    //     结果类型 = x 的类型（位宽由它决定）；
                    //   * `__builtin_popcountg(x)`：C23 泛型 popcount，返回 int，
                    //     但缺了这条会落进 W1015（无实害，但产物类型走 int 分支）。
                    // 缺这些臂时，`tree-ssa/trapping-1.c` 的 assoc_barrier 被当
                    // int 处理，浮点值经 rax 截断。
                    if let Expr::Ident { name, .. } = &callee_expr {
                        match name.name.as_str() {
                            "__builtin_assoc_barrier"
                            | "__builtin_stdc_rotate_left"
                            | "__builtin_stdc_rotate_right" => {
                                if let Some(a) = args.first() {
                                    call_ty = a.ty();
                                }
                            },
                            "__builtin_popcountg" => call_ty = int_t(),
                            _ => {},
                        }
                    }
                    // Warn for unknown __builtin_* return types
                    if let Expr::Ident { name, .. } = &callee_expr {
                        if name.name.starts_with("__builtin_")
                            && !matches!(callee_expr.ty(), Type::Func(_, _) | Type::Ptr(_))
                            // libm 数学内建（含传统 f/l 后缀与复数族）的返回类型
                            // 已由 `crate::libm_builtins` 统一给出；名单里不必
                            // 再逐个列名（以前每加一个内建都要双改，漏一处就报
                            // 「assuming int」，而那个警告本身会把返回类型改成
                            // int，是真实缺陷而非噪声）。
                            && crate::libm_builtins::result_type(name.name.as_str()).is_none()
                            && !(matches!(
                                name.name.as_str(),
                                "__builtin_fma"
                                    | "__builtin_fmaf"
                                    | "__builtin_fmal"
                                    // CRC-32 族：返回 uint32_t（call_result_type 已给出）。
                                    | "__builtin_crc32_data8"
                                    | "__builtin_crc32_data16"
                                    | "__builtin_crc32_data32"
                                    | "__builtin_crc32_data64"
                                    | "__builtin_shufflevector"
                                    | "__builtin_shuffle"
                                    | "__builtin_convertvector"
                                    | "__builtin_ceilf"
                                    | "__builtin_floorf"
                                    | "__builtin_roundf"
                                    | "__builtin_ceil"
                                    | "__builtin_floor"
                                    | "__builtin_round"
                                    // long double 变体同上：`call_result_type` 已给出
                                    // LongDouble，漏列只会让已知返回类型的内建报 W1015
                                    // （builtin-fp-int-inexact.c 实测 ceill/floorl/roundl 三条）。
                                    | "__builtin_ceill"
                                    | "__builtin_floorl"
                                    | "__builtin_roundl"
                                    | "__builtin_powl"
                                    | "__builtin_pow"
                                    | "__builtin_powf"
                                    | "__builtin_powi"
                                    | "__builtin_powif"
                                    | "__builtin_powil"
                                    | "__builtin_cpow"
                                    | "__builtin_cpowf"
                                    | "__builtin_cpowl"
                                    | "__builtin_conj"
                                    | "__builtin_conjf"
                                    | "__builtin_conjl"
                                    | "__builtin_cexpi"
                                    | "__builtin_cexpif"
                                    | "__builtin_cexpil"
                                    | "__builtin_memchr"
                                    | "__builtin_stack_save"
                                    | "__builtin_stack_restore"
                                    | "__builtin_alloca"
                                    | "__builtin_va_arg_pack"
                                    | "__builtin_memcmp_eq"
                                    | "__builtin_setjmp"
                                    | "__builtin_clz"
                                    | "__builtin_ctz"
                                    | "__builtin_clzl"
                                    | "__builtin_ctzl"
                                    | "__builtin_clzll"
                                    | "__builtin_ctzll"
                                    | "__builtin_popcount"
                                    | "__builtin_popcountl"
                                    | "__builtin_popcountll"
                                    | "__builtin_va_end"
                                    | "__builtin_clear_padding"
                                    | "__builtin___clear_cache"
                                    | "__builtin_ilogb"
                                    | "__builtin_ilogbf"
                                    | "__builtin_ilogbl"
                                    | "__builtin_iseqsig"
                                    | "__builtin_iseqsigf"
                                    | "__builtin_iseqsigl"
                                    | "__builtin___snprintf_chk"
                                    | "__builtin_memcmp"
                                    | "__builtin_strncmp"
                                    | "__builtin_strncasecmp"
                                    | "__builtin_object_size"
                                    | "__builtin_dynamic_object_size"
                                    | "__builtin_modff"
                                    | "__builtin_fmodf"
                                    | "__builtin_modfl"
                                    | "__builtin_fmodl"
                                    | "__builtin_copysignf"
                                    | "__builtin_copysign"
                                    | "__builtin_copysignl"
                                    | "__builtin_memcpy"
                                    | "__builtin_memset"
                                    | "__builtin_memmove"
                                    | "__builtin_mempcpy"
                                    | "__builtin_strdup"
                                    | "__builtin_strndup"
                                    | "__builtin_stpncpy"
                                    | "__builtin_strncat"
                                    | "__builtin_strncpy"
                                    | "__builtin_strncmp"
                                    | "__builtin_strncasecmp"
                                    | "__builtin_modf"
                                    | "__builtin_ffs"
                                    | "__builtin_ffsl"
                                    | "__builtin_ffsll"
                                    | "__builtin_parity"
                                    | "__builtin_parityl"
                                    | "__builtin_parityll"
                                    | "__builtin_clrsb"
                                    | "__builtin_clrsbl"
                                    | "__builtin_clrsbll"
                                    | "__builtin_printf"
                                    | "__builtin_fprintf"
                                    | "__builtin_snprintf"
                                    | "__builtin_vsnprintf"
                                    // v 家族（`va_list` 版）：实现在
                                    // `codegen::x86_64::special::builtins`，全部转发 libc。
                                    // 返回 int 的格式化输出长度，与上面非 v 版本同型。
                                    | "__builtin_vprintf"
                                    | "__builtin_vfprintf"
                                    | "__builtin_vsprintf"
                                    | "__builtin_abs"
                                    | "__builtin_labs"
                                    | "__builtin_llabs"
                                    | "__builtin_imaxabs"
                                    | "__builtin_mul_overflow_p"
                                    | "__builtin_add_overflow"
                                    | "__builtin_sub_overflow"
                                    | "__builtin_mul_overflow"
                                    // 以下名字已在 `call_result_type` 里有显式返回类型臂;
                                    // 列在这里只为止掉 W1015 误报的噪声。
                                    | "__builtin_malloc"
                                    | "__builtin_calloc"
                                    | "__builtin_realloc"
                                    | "__builtin_aligned_alloc"
                                    | "__builtin_alloca_with_align"
                                    | "__builtin_assume_aligned"
                                    | "__builtin_apply_args"
                                    | "__builtin_apply"
                                    | "__builtin_return"
                                    | "__builtin_unwind_init"
                                    | "__builtin_longjmp"
                                    | "__builtin_isinf_sign"
                                    | "__builtin_isinf_signf"
                                    | "__builtin_isinf_signl"
                                    | "__builtin_iscntrl"
                                    | "__builtin_add_overflow_p"
                                    | "__builtin_sub_overflow_p"
                                    | "__builtin_clzg"
                                    | "__builtin_ctzg"
                                    | "__builtin_va_arg_pack_len"
                                    | "__builtin_strcat"
                                    | "__builtin_fabs"
                                    | "__builtin_fabsf"
                                    | "__builtin_fabsl"
                                    | "__builtin_sprintf"
                                    | "__builtin_strlen"
                                    | "__builtin_return_address"
                                    | "__builtin_frame_address"
                                    | "__builtin_strcpy"
                                    | "__builtin_stpcpy"
                                    | "__builtin_abort"
                                    | "__builtin_exit"
                                    | "__builtin_va_start"
                                    | "__builtin_va_copy"
                                    | "__builtin_expect"
                                    | "__builtin_bswap16"
                                    | "__builtin_bswap32"
                                    | "__builtin_bswap64"
                                    | "__builtin_bswap128"
                                    | "__builtin_sqrt"
                                    | "__builtin_sqrtf"
                                    | "__builtin_sqrtl"
                                    | "__builtin_trunc"
                                    | "__builtin_truncf"
                                    | "__builtin_truncl"
                                    | "__builtin_log"
                                    | "__builtin_logf"
                                    | "__builtin_logl"
                                    | "__builtin_exp"
                                    | "__builtin_expf"
                                    | "__builtin_expl"
                                    | "__builtin_sin"
                                    | "__builtin_sinf"
                                    | "__builtin_sinl"
                                    | "__builtin_isinf"
                                    | "__builtin_isinff"
                                    | "__builtin_isinfl"
                                    | "__builtin_isnan"
                                    | "__builtin_isnanf"
                                    | "__builtin_isnanl"
                                    | "__builtin_isgreater"
                                    | "__builtin_isgreaterequal"
                                    | "__builtin_isless"
                                    | "__builtin_islessequal"
                                    | "__builtin_islessgreater"
                                    | "__builtin_isunordered"
                                    | "__builtin_isnormal"
                                    | "__builtin_isnormalf"
                                    | "__builtin_isnormall"
                                    | "__builtin_finite"
                                    | "__builtin_finitef"
                                    | "__builtin_finitel"
                                    | "__builtin_isfinite"
                                    | "__builtin_isfinitef"
                                    | "__builtin_isfinitel"
                                    | "__builtin_fpclassify"
                                    | "__builtin_signbit"
                                    | "__builtin_signbitf"
                                    | "__builtin_signbitl"
                                    | "__builtin_inf"
                                    | "__builtin_inff"
                                    | "__builtin_infl"
                                    | "__builtin_nan"
                                    | "__builtin_nanf"
                                    | "__builtin_nanl"
                                    // 信令 NaN 家族与上面同形: `call_result_type` 已给出
                                    // double/float/long double, 漏列只会让已知返回类型的内建
                                    // 反而报 W1015「assuming int」(builtin-iseqsig-1.c 实测)。
                                    | "__builtin_nans"
                                    | "__builtin_nansf"
                                    | "__builtin_nansl"
                                    | "__builtin_nanq"
                                    | "__builtin_nansq"
                                    // x86 CPU 检测三件套：真实现在
                                    // `codegen::x86_64::ifunc`（resolver 体复用同一条
                                    // `__dcc_cpu_indicator_init`），返回值都是 int 语义，
                                    // 列在这里只为止掉 W1015「返回类型未知」的噪声——
                                    // 它们本来就是编译器内建，没有声明可写。
                                    | "__builtin_cpu_supports"
                                    | "__builtin_cpu_is"
                                    | "__builtin_cpu_init"
                                    // 内核语料里剩下的全部未知内建（实测 localmodconfig 全树
                                    // 共 39 235 条 W1015，就是下面这两个名字）：它们与上面
                                    // 三件同理，**没有声明可写**，而实现本来就在后端按名字
                                    // 拦截（`codegen::x86_64::special::builtins` 的
                                    // `__builtin_unreachable | __builtin_trap` 臂），
                                    // 并且永远只作语句使用、值从不参与计算，所以下面那句
                                    // 「assuming int」不会改变任何一个产物字节 —— 本条改动
                                    // 是纯诊断，不是类型决定。
                                    // `isdigit`/`strcmp` 是宏展开后的整数谓词（返回 int），
                                    // `extract_return_addr`/`alloca_uninitialized` 返回指针，
                                    // 与各自的无 `__builtin_` 前同事同一口径。
                                    | "__builtin_unreachable"
                                    | "__builtin_prefetch"
                                    | "__builtin_trap"
                                    // `__builtin_bcopy`/`__builtin_bzero` 返回 void，真实现在
                                    // `codegen::x86_64::special::builtins`（分别转发 memmove /
                                    // memset），用例里只作语句使用 —— 与上面三件同理，这里列
                                    // 只是诊断口径，不改变 call_ty。
                                    | "__builtin_bcopy"
                                    | "__builtin_bzero"
                                    | "__builtin_isdigit"
                                    | "__builtin_strcmp"
                                    | "__builtin_extract_return_addr"
                                    | "__builtin_alloca_uninitialized"
                            )
                                // 把「带后缀的 float 内建」判据从 or-pattern 里拆出来：
                                // Rust 的 guard 作用于**整个** or-pattern 臂，`_ if g` 会
                                // 把上面所有字面量也纳入 guard 管辖——g 为假时整条匹配
                                // 失败，于是名单里的每个内建都误报 W1015（曾实测
                                // `__builtin_memcpy` 报「返回类型未知」）。拆成独立 `||`
                                // 后，字面量名单只看自身命中，后缀判据只兜住 `q/f/l` 等
                                // 变体，名单内建不再误报。
                                || Self::float_builtin_suffix(name.name.as_str()).is_some())
                        {
                            self.warn_here(
                                "W1015",
                                format!(
                                    "return type of '{}' is not known; assuming int",
                                    name.name
                                ),
                                Some("declare the builtin before use or check the name spelling"),
                            );
                        }
                    }
                    // GCC 兼容: 将标准库 llabs 调用重写为
                    // __builtin_llabs, 以便 codegen 折叠.
                    // 注意: abs/labs 不重写, 因为 builtin handler
                    // 不处理参数截断 (int abs(int) 需要先截断到 32 位).
                    let callee_expr = match callee_expr {
                        Expr::Ident {
                            ref name,
                            span: ref sp,
                            ref ty,
                        } if name.name == "llabs" => Expr::Ident {
                            name: crate::ast::Ident {
                                name: "__builtin_llabs".to_string(),
                                span: sp.clone(),
                            },
                            span: sp.clone(),
                            ty: ty.clone(),
                        },
                        other => other,
                    };
                    e = Expr::Call {
                        callee: Box::new(callee_expr),
                        args,
                        span: sp.clone(),
                        ty: call_ty,
                    };
                },
                TokKind::LBracket => {
                    self.advance();
                    let idx = self.parse_expr()?;
                    if !self.expect(TokKind::RBracket, "']'") {
                        return None;
                    }
                    // C11 6.5.2.1: `a[b]` ≡ `*((a)+(b))`. Either operand may
                    // be the pointer; the other is integer. If the first is
                    // a scalar but the second is a pointer/array, swap them
                    // so downstream codegen always sees `arr=pointer, idx=int`.
                    // (pr22061-1: `N[(char*)x]` — reversed subscript)
                    let (arr_expr, idx_expr, ty) = {
                        let e_is_ptr =
                            matches!(e.ty(), Type::Ptr(_) | Type::Array(_, _) | Type::Vector(_, _));
                        let idx_is_ptr = matches!(
                            idx.ty(),
                            Type::Ptr(_) | Type::Array(_, _) | Type::Vector(_, _)
                        );
                        if !e_is_ptr && idx_is_ptr {
                            let ty = Self::index_result_type(&idx);
                            (idx, e, ty)
                        } else {
                            let ty = Self::index_result_type(&e);
                            (e, idx, ty)
                        }
                    };
                    e = Expr::Index {
                        arr: Box::new(arr_expr),
                        idx: Box::new(idx_expr),
                        span: sp.clone(),
                        ty,
                    };
                },
                TokKind::Dot => {
                    self.advance();
                    let f = self.parse_ident()?;
                    let ty = self.type_of_member(&e, &f, false);
                    e = Expr::Member {
                        expr: Box::new(e),
                        field: f,
                        span: sp.clone(),
                        ty,
                        is_arrow: false,
                    };
                },
                TokKind::Arrow => {
                    self.advance();
                    let f = self.parse_ident()?;
                    let ty = self.type_of_member(&e, &f, true);
                    e = Expr::Member {
                        expr: Box::new(e),
                        field: f,
                        span: sp.clone(),
                        ty,
                        is_arrow: true,
                    };
                },
                TokKind::PlusPlus => {
                    self.advance();
                    let ty = e.ty();
                    e = Expr::PostInc {
                        e: Box::new(e),
                        span: sp.clone(),
                        ty,
                    };
                },
                TokKind::MinusMinus => {
                    self.advance();
                    let ty = e.ty();
                    e = Expr::PostDec {
                        e: Box::new(e),
                        span: sp.clone(),
                        ty,
                    };
                },
                _ => break,
            }
        }
        Some(e)
    }

    fn parse_primary(&mut self) -> Option<Expr> {
        let sp = self.cur.span.clone();
        match self.cur.kind {
            TokKind::Number => {
                let s = &self.cur.text;
                let v = parse_int_lit(s);
                let suffix = s.trim_start_matches(|c: char| {
                    c.is_ascii_hexdigit() || c == 'x' || c == 'X' || c == 'b' || c == 'B'
                });
                let has_unsigned = suffix.chars().any(|c| c == 'u' || c == 'U');
                let long_count = suffix.chars().filter(|c| *c == 'l' || *c == 'L').count();
                // C 标准 6.4.4.1: 无后缀整数常量的类型:
                //   十进制: int → long → long long (仅 signed)
                //   十六进制/八进制: int → unsigned int → long → unsigned long
                //                                  → long long → unsigned long long
                // 值 v 是 i128, 非负. 判断其是否适合某类型.
                let is_hex_or_oct = s.starts_with("0x")
                    || s.starts_with("0X")
                    || s.starts_with("0b")
                    || s.starts_with("0B")
                    || (s.starts_with('0')
                        && s.len() > 1
                        && s[1..].chars().all(|c| c.is_ascii_digit()));
                let ty = if has_unsigned {
                    match long_count {
                        2.. => Type::ULongLong,
                        1 => Type::ULong,
                        // 后缀只决定起点, 大小仍要参与: `0xffffffffffffffffu` 的类型是
                        // `unsigned long`, 不是 `unsigned int`。按后缀直接定成 UInt 会把它
                        // 截断成 0xffffffff —— `#define trim64(x) ((x) & 0xffffffffffffffffu)`
                        // 于是只剩低 32 位, lmathlib 的 xoshiro 高位被清零。
                        _ => {
                            if v <= 0xFFFF_FFFF {
                                Type::UInt
                            } else if v <= u64::MAX as i128 {
                                Type::ULong
                            } else {
                                Type::ULongLong
                            }
                        },
                    }
                } else if long_count > 0 {
                    // 无 u 后缀: 十进制只在有符号类型里挑(l/long long), 十六/八进制
                    // 超出 i64 时按 C11 6.4.4.1 落到对应的无符号类型。
                    match long_count {
                        2.. => {
                            if is_hex_or_oct && v > i64::MAX as i128 {
                                Type::ULongLong
                            } else {
                                Type::LongLong
                            }
                        },
                        _ => {
                            if is_hex_or_oct && v > i64::MAX as i128 {
                                Type::ULong
                            } else {
                                Type::Long
                            }
                        },
                    }
                } else {
                    // 无后缀: 按值大小选择第一个能容纳的类型
                    let fits_u32 = (0..=0xFFFFFFFF).contains(&v);
                    let fits_i32 = (0..=0x7FFFFFFF).contains(&v);
                    let fits_i64 = v >= 0 && v <= i64::MAX as i128;
                    if is_hex_or_oct {
                        // hex/oct: int → unsigned int → long → unsigned long → ...
                        if fits_i32 {
                            Type::Int
                        } else if fits_u32 {
                            Type::UInt
                        } else if fits_i64 {
                            Type::Long
                        } else {
                            Type::ULong
                        }
                    } else {
                        // decimal: int → long → long long
                        if fits_i32 {
                            Type::Int
                        } else if fits_i64 {
                            Type::Long
                        } else {
                            Type::LongLong
                        }
                    }
                };
                // C99 虚数后缀: 3i / 3j → _Complex int 虚数字面量 (实部 0)
                let is_imag = suffix
                    .chars()
                    .any(|c| c == 'i' || c == 'I' || c == 'j' || c == 'J');
                self.advance();
                if is_imag {
                    // 整数虚数字面量全程走 i128，避免经 f64 中转丢精度。
                    Some(Expr::ComplexIntLit {
                        real: 0,
                        imag: v,
                        span: sp,
                        ty: Type::Complex(Box::new(ty.into())),
                    })
                } else {
                    Some(Expr::Int { v, span: sp, ty })
                }
            },
            TokKind::FloatLit => {
                let s = &self.cur.text;
                let s: &str = s;
                // C99 浮点虚数字面量: 后缀组合为 类型后缀(f/F/l/L) + 虚数后缀(i/I/j/J)
                // 或 虚数后缀 + 类型后缀, 如 "2.0fi", "2.0if", "2.0i"
                // 先检测虚数后缀 (i/I/j/J), 再检测类型后缀 (f/F/l/L)
                let mut stripped = s;
                let mut is_imag = false;
                // 检查末尾是否有 i/I/j/J
                if stripped.ends_with(['i', 'I', 'j', 'J']) {
                    is_imag = true;
                    stripped = &stripped[..stripped.len() - 1];
                }
                // 提取类型后缀 (在去掉虚数后缀之后)
                let ty = match strip_float_suffix(stripped) {
                    Some((rest, t)) => {
                        stripped = rest;
                        t
                    },
                    None => Type::Double,
                };
                // 如果之前没找到虚数后缀, 再检查原始字符串开头是否有
                // 类型后缀后跟虚数后缀的情况 (如 "2.0if")
                if !is_imag && stripped.ends_with(['i', 'I', 'j', 'J']) {
                    is_imag = true;
                    stripped = &stripped[..stripped.len() - 1];
                }
                let v_s = stripped;
                // 按源码语义类型构造编译期值。LongDouble 必须由原始文本
                // 直接正确舍入到真 80-bit，严禁经 f64 中转（否则
                // `0.1L` 会丢成 f64 拓宽值）；解析失败才显式回落 f64。
                let c: FloatConst = match ty {
                    Type::LongDouble => match crate::float80::from_decimal(v_s) {
                        Some(bits) => FloatConst::LongDouble(bits),
                        None => FloatConst::F64(v_s.parse().unwrap_or(0.0)),
                    },
                    Type::Float => {
                        FloatConst::F32(if v_s.starts_with("0x") || v_s.starts_with("0X") {
                            // Rust 的 `f32::from_str` 不接受十六进制浮点
                            // （`0x1.4ccccep+0`），直接 parse 会 Err → 静默变成
                            // 0.0 —— `float x = 0x1p+63f;` 旧实现得到 0。
                            // 先由 parse_hex_float 精确成 f64（f32 的 24 位尾数
                            // 是 f64 53 位尾数的真子集，双舍入无影响），再按
                            // 最近舍入窄化，与 C11 6.4.4.2p5 一致。
                            parse_hex_float(v_s) as f32
                        } else {
                            v_s.parse::<f32>().unwrap_or(0.0)
                        })
                    },
                    Type::Float128 => {
                        // binary128 必须按位精确求值 (113 位尾数 f64 装不下)。
                        // 十六进制字面量走 `from_hex`, 十进制走 `from_decimal`
                        // (对可精确 f64 表示的子集完全精确)。
                        if v_s.starts_with("0x") || v_s.starts_with("0X") {
                            FloatConst::Float128(
                                crate::float128::from_hex(v_s).unwrap_or([0u8; 16]),
                            )
                        } else {
                            FloatConst::Float128(
                                crate::float128::from_decimal(v_s).unwrap_or([0u8; 16]),
                            )
                        }
                    },
                    _ => {
                        if v_s.starts_with("0x") || v_s.starts_with("0X") {
                            FloatConst::F64(parse_hex_float(v_s))
                        } else {
                            FloatConst::F64(v_s.parse().unwrap_or(0.0))
                        }
                    },
                };
                self.advance();
                if is_imag {
                    // 虚数字面量: 4.0i → _Complex double (实部 0, 虚部 v)
                    Some(Expr::ComplexLit {
                        real: FloatConst::zero(&ty),
                        imag: c,
                        span: sp,
                        ty: Type::Complex(Box::new(ty.into())),
                    })
                } else {
                    Some(Expr::Float { c, span: sp, ty })
                }
            },
            TokKind::StringLit => {
                let mut data = parse_str(&self.cur.text);
                self.advance();
                let mut is_wide = false;
                // 窄字符串与宽字符串拼接: "a" L"b" → L"ab"
                while self.cur.kind == TokKind::StringLit || self.cur.kind == TokKind::WideStringLit
                {
                    if self.cur.kind == TokKind::WideStringLit {
                        // 如果之前只有窄字符串, 先将其提升为宽格式
                        if !is_wide {
                            is_wide = true;
                            let narrow = std::mem::take(&mut data);
                            let wchar_sz = if self.opts.short_wchar { 2 } else { 4 };
                            data = Vec::with_capacity(narrow.len() * wchar_sz);
                            widen_to_wchar(&mut data, &narrow, wchar_sz);
                        }
                        let wide_bytes = parse_wide_str(&self.cur.text, self.opts.short_wchar);
                        data.extend(wide_bytes);
                    } else {
                        if is_wide {
                            // 已有宽数据: 窄字符串每字节提升为 wchar_t
                            let narrow = parse_str(&self.cur.text);
                            let wchar_sz = if self.opts.short_wchar { 2 } else { 4 };
                            widen_to_wchar(&mut data, &narrow, wchar_sz);
                        } else {
                            data.extend(parse_str(&self.cur.text));
                        }
                    }
                    self.advance();
                }
                // NUL 终止符 (宽字符串需要多个零字节)
                if is_wide {
                    let wchar_sz = if self.opts.short_wchar { 2 } else { 4 };
                    data.resize(data.len() + wchar_sz, 0);
                    let wchar_ty = if self.opts.short_wchar { Type::Short } else { Type::Int };
                    Some(Expr::String {
                        data,
                        span: sp,
                        ty: Type::Ptr(Box::new(wchar_ty.into())),
                    })
                } else {
                    data.push(0);
                    Some(Expr::String {
                        data,
                        span: sp,
                        ty: Type::Ptr(Box::new(Type::Char.into())),
                    })
                }
            },
            TokKind::WideStringLit => {
                let short_wchar = self.opts.short_wchar;
                let mut data = parse_wide_str(&self.cur.text, short_wchar);
                self.advance();
                // 宽字符串与窄字符串拼接: L"a" "b" → L"ab"
                while self.cur.kind == TokKind::WideStringLit || self.cur.kind == TokKind::StringLit
                {
                    if self.cur.kind == TokKind::WideStringLit {
                        data.extend(parse_wide_str(&self.cur.text, short_wchar));
                    } else {
                        // 窄字符串: 每个字节提升为 wchar_t (UTF-32LE/UTF-16LE)
                        let narrow = parse_str(&self.cur.text);
                        let wchar_sz = if short_wchar { 2 } else { 4 };
                        widen_to_wchar(&mut data, &narrow, wchar_sz);
                    }
                    self.advance();
                }
                // NUL 终止符 (宽字符串需要 wchar_sz 个零字节)
                let wchar_sz = if short_wchar { 2 } else { 4 };
                data.resize(data.len() + wchar_sz, 0);
                // wchar_t = int (4 bytes) on Linux, or short (2 bytes) with -fshort-wchar
                let wchar_ty = if short_wchar { Type::Short } else { Type::Int };
                Some(Expr::String {
                    data,
                    span: sp,
                    ty: Type::Ptr(Box::new(wchar_ty.into())),
                })
            },
            // u"..." char16_t string literal
            TokKind::Char16StringLit => {
                let mut data = parse_char16_str(&self.cur.text);
                self.advance();
                while self.cur.kind == TokKind::Char16StringLit {
                    data.extend(parse_char16_str(&self.cur.text));
                    self.advance();
                }
                // pointer to char16_t
                Some(Expr::String {
                    data,
                    span: sp,
                    ty: Type::Ptr(Box::new(Type::Char16.into())),
                })
            },
            // U"..." char32_t string literal
            TokKind::Char32StringLit => {
                let mut data = parse_char32_str(&self.cur.text);
                self.advance();
                while self.cur.kind == TokKind::Char32StringLit {
                    data.extend(parse_char32_str(&self.cur.text));
                    self.advance();
                }
                // pointer to char32_t
                Some(Expr::String {
                    data,
                    span: sp,
                    ty: Type::Ptr(Box::new(Type::Char32.into())),
                })
            },
            TokKind::CharLit => {
                let v = parse_chr(&self.cur.text);
                self.advance();
                Some(Expr::Char {
                    v,
                    span: sp,
                    ty: Type::Int,
                })
            },
            // L'x' / L'\u00e9' 宽字符字面量: 编码为 UTF-32LE (wchar_t 在 Linux
            // 为 4 字节 int) 或 UTF-16LE (-fshort-wchar 时为 2 字节).
            // Expr::Char.v 为 i128, 可完整容纳 wchar_t 值.
            TokKind::WideCharLit => {
                let short_wchar = self.opts.short_wchar;
                let wide_text = &self.cur.text;
                let bytes = parse_wide_str(wide_text, short_wchar);
                let v = if short_wchar {
                    // UTF-16LE: 2 bytes per char
                    if bytes.len() >= 2 {
                        u16::from_le_bytes([bytes[0], bytes[1]]) as i128
                    } else {
                        0
                    }
                } else {
                    // UTF-32LE: 4 bytes per char
                    if bytes.len() >= 4 {
                        u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as i128
                    } else {
                        0
                    }
                };
                self.advance();
                let wchar_ty = if short_wchar { Type::Short } else { Type::Int };
                Some(Expr::Char {
                    v,
                    span: sp,
                    ty: wchar_ty,
                })
            },
            // u'x' char16_t character literal
            TokKind::Char16Lit => {
                let text = &self.cur.text;
                let bytes = parse_char16_str(text);
                let v = if bytes.len() >= 2 {
                    u16::from_le_bytes([bytes[0], bytes[1]]) as i128
                } else {
                    0
                };
                self.advance();
                Some(Expr::Char {
                    v,
                    span: sp,
                    ty: Type::Char16,
                })
            },
            // U'x' char32_t character literal
            TokKind::Char32Lit => {
                let text = &self.cur.text;
                let bytes = parse_char32_str(text);
                let v = if bytes.len() >= 4 {
                    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as i128
                } else {
                    0
                };
                self.advance();
                Some(Expr::Char {
                    v,
                    span: sp,
                    ty: Type::Char32,
                })
            },
            TokKind::Ident => {
                let t = self.cur.text.clone();
                // C99 __func__ / GCC __FUNCTION__ / __PRETTY_FUNCTION__:
                // 编译期折叠为当前函数名字符串字面量.
                if t == "__func__" || t == "__FUNCTION__" || t == "__PRETTY_FUNCTION__" {
                    self.advance();
                    let name_str = self.current_function.clone().unwrap_or_default();
                    let mut data = name_str.into_bytes();
                    data.push(0);
                    return Some(Expr::String {
                        data,
                        span: sp,
                        ty: Type::Ptr(Box::new(Type::Char.into())),
                    });
                }
                if let Some((val, cty)) = self.enum_consts.get(&t).cloned() {
                    self.advance();
                    return Some(Expr::Int {
                        v: val as i128,
                        span: sp,
                        ty: cty,
                    });
                }
                let id = Ident {
                    name: t,
                    span: sp.clone(),
                };
                self.advance();
                let id_ty = self.lookup_ident_type(&id.name);
                Some(Expr::Ident {
                    name: id,
                    span: sp,
                    ty: id_ty,
                })
            },
            TokKind::LParen => {
                self.advance();
                // (__extension__ expr): complex.h 中 _Complex_I 宏展开为
                // (__extension__ 1.0iF), 此处 __extension__ 是表达式前缀
                // 而非类型说明符 (is_type_specifier_ident 也列出它, 需先
                // 排除后随表达式的情况, 否则 parse_type 会误报 E0003)
                if self.cur.kind == TokKind::Ident
                    && self.cur.text == "__extension__"
                    && !self.is_peek_type_start()
                {
                    self.advance(); // __extension__
                    let e = self.parse_expr()?;
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    return Some(e);
                }
                // 检查是否是复合字面量: (type){...}
                if self.is_type_start() {
                    // 尝试解析类型
                    let saved_pos = self.cur.clone();
                    let saved_peek = self.peek.clone();
                    if let Some(mut ty) = self.parse_type() {
                        if self.cur.kind == TokKind::RParen && self.peek.kind == TokKind::LBrace {
                            // 复合字面量: (type){...}
                            self.advance(); // 跳过 )
                            self.advance(); // 跳过 {
                            let mut inits = Vec::new();
                            while self.cur.kind != TokKind::RBrace {
                                let item = if self.cur.kind == TokKind::Dot
                                    || self.cur.kind == TokKind::LBracket
                                {
                                    // 指定初始化器 (支持链式: .a.b.c / [0].field)
                                    let designator = self.parse_designator()?;
                                    if !self.expect(TokKind::Assign, "'='") {
                                        return None;
                                    }
                                    let value = self.parse_expr_bp(2)?;
                                    InitItem::Designated { designator, value }
                                } else if self.cur.kind == TokKind::Ident
                                    && self.peek.kind == TokKind::Colon
                                {
                                    // GNU 旧式指定初始化器: field: value
                                    let field_name = self.cur.text.clone();
                                    let field_span = self.cur.span.clone();
                                    self.advance(); // ident
                                    self.advance(); // :
                                    let value = self.parse_expr_bp(2)?;
                                    InitItem::Designated {
                                        designator: Designator::Field(Ident {
                                            name: field_name,
                                            span: field_span,
                                        }),
                                        value,
                                    }
                                } else {
                                    let e = self.parse_expr_bp(2)?;
                                    InitItem::Expr(e)
                                };
                                inits.push(item);
                                if self.cur.kind == TokKind::Comma {
                                    self.advance();
                                } else {
                                    break;
                                }
                            }
                            if !self.expect(TokKind::RBrace, "'}'") {
                                return None;
                            }
                            // Infer array size from initializer count
                            if let Type::Array(elem, ArraySize::Const(0)) = &ty {
                                let count = inits.len();
                                ty = Type::Array(elem.clone(), ArraySize::Const(count));
                            }
                            return Some(Expr::CompoundLit {
                                ty,
                                inits,
                                span: sp,
                            });
                        }
                    }
                    // 不是复合字面量，恢复状态
                    self.cur = saved_pos;
                    self.peek = saved_peek;
                }
                let e = self.parse_expr()?;
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                Some(e)
            },
            TokKind::LBrace => {
                // 初始化列表: {1, 2, 3} 或 {.x = 1, .y = 2} 或 {.a.b.c = 1, [0].x = 2}
                self.advance();
                let mut inits = Vec::new();
                while self.cur.kind != TokKind::RBrace {
                    let item = if self.cur.kind == TokKind::Dot
                        || self.cur.kind == TokKind::LBracket
                    {
                        // 指定初始化器 (支持链式: .a.b.c / [0].field)
                        let designator = self.parse_designator()?;
                        if !self.expect(TokKind::Assign, "'='") {
                            return None;
                        }
                        let value = self.parse_expr_bp(2)?;
                        InitItem::Designated { designator, value }
                    } else if self.cur.kind == TokKind::Ident && self.peek.kind == TokKind::Colon {
                        // GNU 旧式指定初始化器: field: value
                        let field_name = self.cur.text.clone();
                        let field_span = self.cur.span.clone();
                        self.advance(); // ident
                        self.advance(); // :
                        let value = self.parse_expr_bp(2)?;
                        InitItem::Designated {
                            designator: Designator::Field(Ident {
                                name: field_name,
                                span: field_span,
                            }),
                            value,
                        }
                    } else {
                        // 普通初始化值
                        let e = self.parse_expr_bp(2)?;
                        InitItem::Expr(e)
                    };
                    inits.push(item);
                    if self.cur.kind == TokKind::Comma {
                        self.advance();
                    } else {
                        break;
                    }
                }
                if !self.expect(TokKind::RBrace, "'}'") {
                    return None;
                }
                Some(Expr::InitList {
                    inits,
                    span: sp,
                    ty: Type::Int,
                }) // 类型稍后由上下文确定
            },
            _ => {
                self.err_here(
                    "E0006",
                    format!("expected expression, got {:?}", self.cur.kind),
                    Some("expected a value, variable, or expression here"),
                );
                None
            },
        }
    }

    /// 扫描类型里携带的表达式（目前唯一形态是 VLA 维度 `ArraySize::Var`）。
    ///
    /// 为什么这是独立的通路而不是「函数体遍历」的一个分支：类型树与表达式树是
    /// 两棵结构，`int a[n]` 的 `n` 挂在 `v.ty` 上，只走 `v.init` 与语句永远看不到它
    /// （看不到 ⇒ 不进 upvars ⇒ 没有静态链槽 ⇒ 序言按 0 分配 VLA 帧）。
    fn collect_upvars_type(
        ty: &Type,
        local_vars: &HashMap<String, Type>,
        parent_locals: &HashMap<String, Type>,
        out: &mut Vec<(String, i64)>,
    ) {
        match ty {
            Type::Ptr(q)
            | Type::Complex(q)
            | Type::Imaginary(q)
            | Type::Vector(q, _)
            | Type::Atomic(q) => {
                Self::collect_upvars_type(&q.base, local_vars, parent_locals, out);
            },
            Type::Array(elem, ArraySize::Var(se)) => {
                Self::collect_upvars_expr(se, local_vars, parent_locals, out);
                Self::collect_upvars_type(&elem.base, local_vars, parent_locals, out);
            },
            Type::Array(elem, _) => {
                Self::collect_upvars_type(&elem.base, local_vars, parent_locals, out);
            },
            Type::Func(ret, params) => {
                Self::collect_upvars_type(&ret.base, local_vars, parent_locals, out);
                for p in params {
                    Self::collect_upvars_type(&p.base, local_vars, parent_locals, out);
                }
            },
            // VM struct/union: 字段类型可能是 VLA（GCC 扩展 variable-sized struct），
            // 字段的 VLA 维度表达式在嵌套函数里可能引用外层作用域变量（upvar）。
            // 普通 struct 的字段类型是全局作用域的（不能吃静态链），但 VM struct
            // 是局部定义的，其字段类型在使用点（sizeof / 变量声明）会被运行时求值，
            // 维度表达式里的标识符因此可能是 upvar。
            Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, _, _) => {
                for f in fields.iter() {
                    Self::collect_upvars_type(&f.ty, local_vars, parent_locals, out);
                }
            },
            // 其余类型不携带运行时表达式
            Type::Void
            | Type::Bool
            | Type::Char
            | Type::SChar
            | Type::UChar
            | Type::Char8
            | Type::Char16
            | Type::Char32
            | Type::Short
            | Type::UShort
            | Type::Int
            | Type::UInt
            | Type::Long
            | Type::ULong
            | Type::LongLong
            | Type::ULongLong
            | Type::Int128
            | Type::UInt128
            | Type::Float
            | Type::Double
            | Type::LongDouble
            | Type::Float128
            | Type::Fract
            | Type::Accum
            | Type::Enum(_, _, _)
            | Type::Named(_) => {},
        }
    }

    /// 收集一个形参声明携带的外层变量：类型里的 VLA 维度（内层，保留在
    /// `Ptr(Array(..))` 里）与 `vla_dim`（数组参数退化时被丢弃的最外层维度，
    /// 但仍在调用入口求值 —— 副作用与静态链读都需要它）。
    fn collect_upvars_param(
        p: &Param,
        local_vars: &HashMap<String, Type>,
        parent_locals: &HashMap<String, Type>,
        out: &mut Vec<(String, i64)>,
    ) {
        Self::collect_upvars_type(&p.ty, local_vars, parent_locals, out);
        if let Some(d) = &p.vla_dim {
            Self::collect_upvars_expr(d, local_vars, parent_locals, out);
        }
    }

    /// 收集嵌套函数捕获的外层变量
    fn collect_upvars(
        items: &[BlockItem],
        local_vars: &HashMap<String, Type>,
        parent_locals: &HashMap<String, Type>,
        out: &mut Vec<(String, i64)>,
    ) {
        for item in items {
            match item {
                BlockItem::Stmt(s) => Self::collect_upvars_stmt(s, local_vars, parent_locals, out),
                BlockItem::Decl(Decl::Var(v)) => {
                    // 检查初始化表达式中的外层变量引用
                    if let Some(init) = &v.init {
                        Self::collect_upvars_expr(init, local_vars, parent_locals, out);
                    }
                    // 声明类型里的 VLA 维度（`long a[n];`）也是一次引用：它不在
                    // init 也不在任何语句里
                    Self::collect_upvars_type(&v.ty, local_vars, parent_locals, out);
                    // 新声明的局部变量加入 local_vars (不修改原始 map, 只在递归时传递)
                },
                BlockItem::Decl(Decl::Func(f)) => {
                    // 递归检查嵌套函数体
                    if let Some(body) = &f.body {
                        Self::collect_upvars(&body.items, local_vars, parent_locals, out);
                    }
                    // 嵌套函数的形参类型同样可以带 VLA 维度（兄弟函数的参数引用
                    // 是外层函数的局部，与顶层那份 params 循环同一条通路）
                    for p in &f.params {
                        Self::collect_upvars_param(p, local_vars, parent_locals, out);
                    }
                },
                // 块级 typedef 可以是 VLA typedef（`typedef int arr[n];`），类型树里
                // 同样携带一次外层引用；块级 asm 的操作数也是普通表达式。
                BlockItem::Decl(Decl::Typedef { ty, .. }) => {
                    Self::collect_upvars_type(ty, local_vars, parent_locals, out);
                },
                BlockItem::Decl(Decl::GlobalAsm {
                    outputs, inputs, ..
                }) => {
                    for e in outputs.iter().chain(inputs.iter()) {
                        Self::collect_upvars_expr(e, local_vars, parent_locals, out);
                    }
                },
                // 结构/联合/枚举定义不携带运行时表达式（块级字段类型不能是 VLA，
                // 枚举值是整型常量）
                BlockItem::Decl(Decl::StructDef(_) | Decl::UnionDef(_) | Decl::EnumDef(_)) => {},
            }
        }
    }
    fn collect_upvars_stmt(
        s: &Stmt,
        local_vars: &HashMap<String, Type>,
        parent_locals: &HashMap<String, Type>,
        out: &mut Vec<(String, i64)>,
    ) {
        match s {
            Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. } => {
                Self::collect_upvars_expr(e, local_vars, parent_locals, out)
            },
            Stmt::Return { val: None, .. } => {},
            Stmt::Block { b, .. } => Self::collect_upvars(&b.items, local_vars, parent_locals, out),
            Stmt::If {
                cond, then_, else_, ..
            } => {
                Self::collect_upvars_expr(cond, local_vars, parent_locals, out);
                Self::collect_upvars_stmt(then_, local_vars, parent_locals, out);
                if let Some(e) = else_ {
                    Self::collect_upvars_stmt(e, local_vars, parent_locals, out);
                }
            },
            Stmt::While { cond, body, .. } | Stmt::Do { body, cond, .. } => {
                Self::collect_upvars_expr(cond, local_vars, parent_locals, out);
                Self::collect_upvars_stmt(body, local_vars, parent_locals, out);
            },
            Stmt::For {
                init,
                cond,
                step,
                body,
                ..
            } => {
                if let Some(i) = init {
                    Self::collect_upvars_stmt(i, local_vars, parent_locals, out);
                }
                if let Some(c) = cond {
                    Self::collect_upvars_expr(c, local_vars, parent_locals, out);
                }
                if let Some(s) = step {
                    Self::collect_upvars_expr(s, local_vars, parent_locals, out);
                }
                Self::collect_upvars_stmt(body, local_vars, parent_locals, out);
            },
            Stmt::Switch { expr, cases, .. } => {
                Self::collect_upvars_expr(expr, local_vars, parent_locals, out);
                for c in cases {
                    Self::collect_upvars(&c.body.items, local_vars, parent_locals, out);
                }
            },
            Stmt::GotoIndirect { expr, .. } => {
                Self::collect_upvars_expr(expr, local_vars, parent_locals, out);
            },
            Stmt::Label { stmt, .. } => {
                Self::collect_upvars_stmt(stmt, local_vars, parent_locals, out);
            },
            Stmt::AsmGoto {
                outputs, inputs, ..
            } => {
                for o in outputs {
                    Self::collect_upvars_expr(o, local_vars, parent_locals, out);
                }
                for i in inputs {
                    Self::collect_upvars_expr(i, local_vars, parent_locals, out);
                }
            },
            // C++ 零成本 EH：受保护调用本身是一整条语句（里面就是那次可能招
            // 异常的实际 call），落地垫的两个接收者也是表达式——两者今天都不进
            // 这条遍历，而嵌套函数体里完全可以有它们。
            Stmt::Invoke { call, .. } => {
                Self::collect_upvars_stmt(call, local_vars, parent_locals, out);
            },
            Stmt::EhLandingPad {
                object, selector, ..
            } => {
                Self::collect_upvars_expr(object, local_vars, parent_locals, out);
                Self::collect_upvars_expr(selector, local_vars, parent_locals, out);
            },
            // 剩下的语句不携带表达式
            Stmt::Break { .. }
            | Stmt::Continue { .. }
            | Stmt::Goto { .. }
            | Stmt::Fallthrough { .. } => {},
        }
    }
    fn collect_upvars_expr(
        e: &Expr,
        local_vars: &HashMap<String, Type>,
        parent_locals: &HashMap<String, Type>,
        out: &mut Vec<(String, i64)>,
    ) {
        // 类型侧统一走一遍：结果类型自己就能携带 VLA 维度（`int (*p)[n]` 的下标
        // 结果、VLA 类型的转换与复合字面量），逐变体重复一遍必漏。
        let e_ty = e.ty();
        Self::collect_upvars_type(&e_ty, local_vars, parent_locals, out);
        match e {
            Expr::Ident { name, .. } => {
                let n = &name.name;
                // 如果变量不在当前局部变量表中, 但在父级局部变量表中, 则是捕获的 upvar
                if !local_vars.contains_key(n)
                    && parent_locals.contains_key(n)
                    && !out.iter().any(|(name, _)| name == n)
                {
                    // 偏移占位符 0, 实际偏移在 codegen 中计算
                    out.push((n.clone(), 0));
                }
            },
            Expr::Binop { l, r, .. } => {
                Self::collect_upvars_expr(l, local_vars, parent_locals, out);
                Self::collect_upvars_expr(r, local_vars, parent_locals, out);
            },
            Expr::Unary { e, .. } => Self::collect_upvars_expr(e, local_vars, parent_locals, out),
            Expr::Assign { l, r, .. } => {
                Self::collect_upvars_expr(l, local_vars, parent_locals, out);
                Self::collect_upvars_expr(r, local_vars, parent_locals, out);
            },
            Expr::Call { callee, args, .. } => {
                Self::collect_upvars_expr(callee, local_vars, parent_locals, out);
                for a in args {
                    Self::collect_upvars_expr(a, local_vars, parent_locals, out);
                }
            },
            Expr::Member { expr, .. } => {
                Self::collect_upvars_expr(expr, local_vars, parent_locals, out)
            },
            Expr::Index { arr, idx, .. } => {
                Self::collect_upvars_expr(arr, local_vars, parent_locals, out);
                Self::collect_upvars_expr(idx, local_vars, parent_locals, out);
            },
            Expr::Cond {
                cond, then_, else_, ..
            } => {
                Self::collect_upvars_expr(cond, local_vars, parent_locals, out);
                Self::collect_upvars_expr(then_, local_vars, parent_locals, out);
                Self::collect_upvars_expr(else_, local_vars, parent_locals, out);
            },
            // 这三条都只携带子表达式；结果类型由函数开头的一次统一走位处理。
            Expr::Cast { e, .. } | Expr::AddrOf { e, .. } | Expr::Deref { e, .. } => {
                Self::collect_upvars_expr(e, local_vars, parent_locals, out);
            },
            Expr::StmtExpr { block, .. } => {
                Self::collect_upvars(&block.items, local_vars, parent_locals, out)
            },
            Expr::VaArg { ap, .. } => {
                Self::collect_upvars_expr(ap, local_vars, parent_locals, out);
            },
            Expr::VaArgPack { .. } => {},
            Expr::AsmExpr {
                outputs, inputs, ..
            } => {
                for o in outputs {
                    Self::collect_upvars_expr(o, local_vars, parent_locals, out);
                }
                for i in inputs {
                    Self::collect_upvars_expr(i, local_vars, parent_locals, out);
                }
            },
            Expr::Real { e, .. } | Expr::Imag { e, .. } => {
                Self::collect_upvars_expr(e, local_vars, parent_locals, out);
            },
            Expr::Comma { l, r, .. } => {
                Self::collect_upvars_expr(l, local_vars, parent_locals, out);
                Self::collect_upvars_expr(r, local_vars, parent_locals, out);
            },
            Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
                for init in inits {
                    match init {
                        InitItem::Expr(e) => {
                            Self::collect_upvars_expr(e, local_vars, parent_locals, out);
                        },
                        InitItem::Designated { designator, value } => {
                            Self::collect_upvars_designator(
                                designator,
                                local_vars,
                                parent_locals,
                                out,
                            );
                            Self::collect_upvars_expr(value, local_vars, parent_locals, out);
                        },
                    }
                }
            },
            Expr::PostInc { e, .. }
            | Expr::PostDec { e, .. }
            | Expr::PreInc { e, .. }
            | Expr::PreDec { e, .. } => {
                Self::collect_upvars_expr(e, local_vars, parent_locals, out);
            },
            // sizeof/alignof/offsetof 的四条：它们的子信息藏在**操作数类型**里而不是子表达式里
            // （`Expr::ty()` 只能给出结果类型 `size_t`），所以必须单独走一遍：
            // `sizeof(vla_typedef)` 与 `offsetof(vla_t, ..)` 都要求运行时维度。
            Expr::SizeofExpr { e, .. } | Expr::AlignofExpr { e, .. } => {
                Self::collect_upvars_expr(e, local_vars, parent_locals, out);
            },
            Expr::SizeofTy { ty, .. } | Expr::AlignofTy { ty, .. } => {
                Self::collect_upvars_type(ty, local_vars, parent_locals, out);
            },
            Expr::Offsetof { ty, indices, .. } => {
                Self::collect_upvars_type(ty, local_vars, parent_locals, out);
                for idx in indices {
                    Self::collect_upvars_expr(idx, local_vars, parent_locals, out);
                }
            },
            // 剩下的变体不携带子表达式，类型侧已由开头统一处理
            Expr::Int { .. }
            | Expr::Float { .. }
            | Expr::ComplexLit { .. }
            | Expr::ComplexIntLit { .. }
            | Expr::String { .. }
            | Expr::Char { .. }
            | Expr::LabelAddr { .. } => {},
        }
    }

    /// 指定初始化器的下标表达式也是普通表达式：`int a[] = { [n] = 3 }` 里的 `n`
    /// 可以指向外层变量，而旧遍历只看 `value`（下标落在 designator 里）。
    fn collect_upvars_designator(
        d: &Designator,
        local_vars: &HashMap<String, Type>,
        parent_locals: &HashMap<String, Type>,
        out: &mut Vec<(String, i64)>,
    ) {
        match d {
            Designator::Field(_) => {},
            Designator::Index(e) => Self::collect_upvars_expr(e, local_vars, parent_locals, out),
            Designator::Range(a, b) => {
                Self::collect_upvars_expr(a, local_vars, parent_locals, out);
                Self::collect_upvars_expr(b, local_vars, parent_locals, out);
            },
            Designator::Chain(items) => {
                for sub in items {
                    Self::collect_upvars_designator(sub, local_vars, parent_locals, out);
                }
            },
        }
    }

    /// 宿主头文件中常见的整型 typedef 重定义（如 dev_t / uint64_t）
    fn is_integer_typedef(ty: &Type) -> bool {
        match ty {
            Type::Atomic(inner) => Self::is_integer_typedef(&inner.base),
            Type::Bool
            | Type::Char
            | Type::SChar
            | Type::UChar
            | Type::Short
            | Type::UShort
            | Type::Int
            | Type::UInt
            | Type::Long
            | Type::ULong
            | Type::LongLong
            | Type::ULongLong
            | Type::Int128
            | Type::UInt128
            | Type::Enum(_, _, _)
            | Type::Named(_) => true,
            _ => false,
        }
    }

    /// glibc/linux 头文件对同一名字的重复 typedef（如 timer_t void* vs int）
    /// 也允许不同作用域内元素类型相同的数组 typedef 重定义（如 pr41935）
    fn typedef_redef_allowed(old: &Type, new: &Type) -> bool {
        if matches!(old, Type::Named(_)) || matches!(new, Type::Named(_)) {
            return true;
        }
        if matches!(old, Type::Ptr(_)) || matches!(new, Type::Ptr(_)) {
            return true;
        }
        // 允许元素类型相同的数组 typedef 重定义（如 int T[n] vs int T[5]）
        // C11 6.7.3p4: 同一作用域内的重复 typedef 需要兼容类型，
        // 但不同作用域允许重名。此处简化处理：只要元素类型相同即允许。
        if let (Type::Array(old_elem, _), Type::Array(new_elem, _)) = (old, new) {
            if Self::types_compatible(&old_elem.base, &new_elem.base) {
                return true;
            }
        }
        false
    }

    /// GCC 扩展「cast to union type」：`(union {…})x` 把 `x` 装进与它同类型的那个
    /// 成员（C 6.5.4 Casting to a union type / GCC 文档：取第一个同类型成员）。
    ///
    /// 以前这里直接产出 `Expr::Cast { Union, x }`，codegen 没有「目标为聚合的 cast」
    /// 这条发射路径，语义层把它拒成 `E1007: unsupported cast involving vector type`
    /// —— 实测 `(union { V(uint8_t,16) src; uint64_t dst[2]; }a).dst[0]` 直接编译失败，
    /// 而这是 `torture/builtin-shufflevector-pr123156.c` 的 bitcast 写法。
    /// 现在脱糖成**已经在跑**的复合字面量通道：`(union {…}){ .src = x }`，后缀
    /// `.dst` 由调用方的 postfix 继续挂上，不新增任何发射路径。
    ///
    /// 成员匹配用严格相等而不是 `types_compatible`：那条判据是给 `_Generic` 用的，
    /// 它把 `int`/`unsigned` 视为兼容，用于选成员会把 `(union {int i; unsigned u;}uval)`
    /// 错归到 `i`。无同类型成员时保留 Cast 形态：GCC 报「cast to union type from type
    /// not present in union」，这里不静默挑一个成员。
    fn desugar_cast_to_union(&self, ty: Type, e: Expr, sp: Span) -> Expr {
        let resolved = self.resolve_type_latest(&ty);
        let fields = match &resolved {
            Type::Union(_, fields, _, _, _) => fields.clone(),
            _ => {
                return Expr::Cast {
                    ty,
                    e: Box::new(e),
                    span: sp,
                };
            },
        };
        let src_ty = e.ty();
        let Some(member) = fields.iter().find(|f| f.ty == src_ty) else {
            return Expr::Cast {
                ty,
                e: Box::new(e),
                span: sp,
            };
        };
        Expr::CompoundLit {
            ty: resolved,
            inits: vec![InitItem::Designated {
                designator: Designator::Field(Ident {
                    name: member.name.clone(),
                    span: sp.clone(),
                }),
                value: e,
            }],
            span: sp,
        }
    }

    /// C11 的类型兼容判定（6.2.7 + 6.7.3）：`_Generic` 选臂、重复声明合并、
    /// `__builtin_types_compatible_p` 三处共用同一个判据。
    ///
    /// 以前这里有三条与 gcc 实测相反的宽松规则，每一条都不是「少一个优化」而是
    /// **错值**（判据表：`.work_tmp/tcp_probe.c` / `tcp_probe2.c`，gcc -O2 与 dcc 逐函数对立即数）：
    ///   * `void *` 与「任意对象指针」算兼容 —— 实测 `__builtin_types_compatible_p(void*, struct page*)`
    ///     gcc=0、旧 dcc=1；`char*` vs `void*`、`void*` vs `int*` 同型错。内核拿它做
    ///     `container_of`/`kunmap`/`min-max` 的类型检查，判成「兼容」就会**走错臂**：
    ///     实测 `mm/shmem.o` 的 `__compiletime_assert_408/410` 两条陷阱引用就是这么留下的
    ///     （站点条件 `if (!(!(__builtin_types_compatible_p(typeof(kaddr), typeof(struct page *))))`，
    ///     正确答案 0 ⇒ `if (0)` ⇒ 死臂）；
    ///   * 同宽度的**有符号/无符号**整型算兼容（`Int|UInt`、`Short|UShort`、`Long|ULong`、
    ///     `LongLong|ULongLong` 各归一组）—— 实测 `int` vs `unsigned` gcc=0、旧 dcc=1；
    ///     `char`/`signed char`/`unsigned char` 在 C 里是**三个不同类型**（gcc 三者互不兼容），
    ///     旧实现把它们并成一组；
    ///   * 数组只比元素基类型、不比元素的限定符 —— 实测 `int[4]` vs `const int[4]` gcc=0、
    ///     旧 dcc=1。
    ///
    /// 保持不动的两条（实测与 gcc 一致，别再改）：pointee 的限定符**要紧**
    /// （`const int*` vs `int*` 两边都是 0）；`unsigned long` vs `unsigned long int` 两边都是 1。
    fn types_compatible(a: &Type, b: &Type) -> bool {
        let a = match a {
            Type::Atomic(inner) => &inner.base,
            other => other,
        };
        let b = match b {
            Type::Atomic(inner) => &inner.base,
            other => other,
        };
        match (a, b) {
            // 整型一律**同变体才算兼容**：符号性是类型的一部分，`int` 与 `unsigned`
            // 不兼容；`char`、`signed char`、`unsigned char` 也是三个不同类型。
            (Type::Bool, Type::Bool) => true,
            (Type::Char, Type::Char) | (Type::SChar, Type::SChar) | (Type::UChar, Type::UChar) => {
                true
            },
            (Type::Short, Type::Short) | (Type::UShort, Type::UShort) => true,
            (Type::Int, Type::Int) | (Type::UInt, Type::UInt) => true,
            (Type::Long, Type::Long) | (Type::ULong, Type::ULong) => true,
            (Type::LongLong, Type::LongLong) | (Type::ULongLong, Type::ULongLong) => true,
            (Type::Float, Type::Float) => true,
            (Type::Double, Type::Double) => true,
            (Type::LongDouble, Type::LongDouble) => true,
            (Type::Ptr(pa), Type::Ptr(pb)) => {
                // 没有「`void *` 与任意对象指针兼容」这种捷径：C11 6.2.7 里 `void *` 只与
                // `void *` 兼容（上面实测 gcc=0）。pointee 的限定符要紧（非顶层）。
                if pa.quals != pb.quals {
                    return false;
                }
                Self::types_compatible(&pa.base, &pb.base)
            },
            (Type::Void, Type::Void) => true,
            (Type::Fract, Type::Fract) => true,
            (Type::Accum, Type::Accum) => true,
            (Type::Struct(na, _, _, false, _), Type::Struct(nb, _, _, false, _)) => na == nb,
            (Type::Union(na, _, _, false, _), Type::Union(nb, _, _, false, _)) => na == nb,
            (Type::Enum(na, va, _), Type::Enum(nb, vb, _)) => {
                if na.is_empty() && nb.is_empty() {
                    // Both anonymous: compatible only if same variants
                    va == vb
                } else {
                    na == nb
                }
            },
            (Type::Array(ea, sa), Type::Array(eb, sb)) => {
                // 元素的限定符也算（实测 `int[4]` vs `const int[4]` gcc=0）：限定符在数组
                // 这里不是「顶层」，它管的是元素类型。
                if ea.quals != eb.quals {
                    return false;
                }
                if !Self::types_compatible(&ea.base, &eb.base) {
                    return false;
                }
                // If both sizes are specified and non-zero, they must match
                match (&sa, &sb) {
                    (ArraySize::Const(0), _) | (_, ArraySize::Const(0)) => true,
                    (ArraySize::Const(a), ArraySize::Const(b)) => a == b,
                    _ => true, // VLA: assume compatible
                }
            },
            _ => a == b,
        }
    }
}

fn parse_int_lit(s: &str) -> i128 {
    let s = strip_int_suffix(s);
    if let Some(r) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        i128::from_str_radix(r, 16).unwrap_or(0)
    } else if let Some(r) = s.strip_prefix("0b").or_else(|| s.strip_prefix("0B")) {
        i128::from_str_radix(r, 2).unwrap_or(0)
    } else if let Some(r) = s
        .strip_prefix("0")
        .filter(|r| !r.is_empty() && r.chars().all(|c| c.is_ascii_digit()))
    {
        i128::from_str_radix(r, 8).unwrap_or(0)
    } else {
        s.parse::<i128>().unwrap_or(0)
    }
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
    let inner = &raw[1..raw.len() - 1];
    let mut d = vec![];
    let bytes = inner.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 1;
            match bytes[i] {
                b'n' => {
                    d.push(b'\n');
                    i += 1;
                },
                b't' => {
                    d.push(b'\t');
                    i += 1;
                },
                b'r' => {
                    d.push(b'\r');
                    i += 1;
                },
                b'a' => {
                    d.push(0x07);
                    i += 1;
                },
                b'b' => {
                    d.push(0x08);
                    i += 1;
                },
                b'f' => {
                    d.push(0x0c);
                    i += 1;
                },
                b'v' => {
                    d.push(0x0b);
                    i += 1;
                },
                b'\\' => {
                    d.push(b'\\');
                    i += 1;
                },
                b'"' => {
                    d.push(b'"');
                    i += 1;
                },
                b'\'' => {
                    d.push(b'\'');
                    i += 1;
                },
                b'?' => {
                    d.push(b'?');
                    i += 1;
                },
                b'x' => {
                    // 十六进制转义: \x 后跟**尽可能多**的十六进制数字 (C11 6.4.4.4),
                    // 值按无符号 char 截断 (窄字符串). 旧实现限制成 2 位, 会把
                    // `\x0002` 错拆成 `\x00` + 字面 "02" (pr49079).
                    i += 1;
                    let mut val: u8 = 0;
                    while i < bytes.len() && bytes[i].is_ascii_hexdigit() {
                        let digit = if bytes[i] <= b'9' {
                            bytes[i] - b'0'
                        } else {
                            (bytes[i] & 0xdf) - b'A' + 10
                        };
                        val = val.wrapping_mul(16).wrapping_add(digit);
                        i += 1;
                    }
                    d.push(val);
                },
                c if (b'0'..=b'7').contains(&c) => {
                    // 八进制转义: \NNN (1-3 位八进制数字)
                    let mut val: u16 = 0;
                    for _ in 0..3 {
                        if i < bytes.len() && bytes[i] >= b'0' && bytes[i] <= b'7' {
                            val = val * 8 + (bytes[i] - b'0') as u16;
                            i += 1;
                        } else {
                            break;
                        }
                    }
                    d.push(val as u8);
                },
                other => {
                    // 未知转义: 保留反斜杠和字符 (GCC 兼容)
                    d.push(b'\\');
                    d.push(other);
                    i += 1;
                },
            }
        } else {
            // 普通字符 (包括 UTF-8 多字节序列)
            if bytes[i] < 0x80 {
                d.push(bytes[i]);
                i += 1;
            } else if bytes[i] == 0xEE && crate::preproc::pua_mapped_byte(bytes, i).is_some() {
                // 非法源字节的 PUA 占位 (U+E000+b): 还原原始字节
                d.push(crate::preproc::pua_mapped_byte(bytes, i).unwrap());
                i += 3;
            } else {
                // UTF-8 多字节字符: 逐字节复制
                d.push(bytes[i]);
                i += 1;
                while i < bytes.len() && bytes[i] & 0xc0 == 0x80 {
                    d.push(bytes[i]);
                    i += 1;
                }
            }
        }
    }
    d
}

/// 将窄字符串每字节零扩展为 `wchar_sz` (2 或 4) 字节的 wchar_t
fn widen_to_wchar(dst: &mut Vec<u8>, narrow: &[u8], wchar_sz: usize) {
    for &b in narrow {
        dst.push(b);
        dst.extend(std::iter::repeat_n(0u8, wchar_sz - 1));
    }
}

/// 宽字符语义下 char 码点的映射: PUA 占位码点 (U+E080..=U+E0FF)
/// 还原为原始字节值, 其余码点保持不变。
fn wide_cp(c: char) -> u32 {
    let cp = c as u32;
    if (0xE080..=0xE0FF).contains(&cp) {
        cp - 0xE000
    } else {
        cp
    }
}

/// Parse wide string literal L"..." to UTF-32LE bytes (4 bytes per wchar_t)
/// or UTF-16LE bytes (2 bytes per wchar_t) when short_wchar is true.
fn parse_wide_str(raw: &str, short_wchar: bool) -> Vec<u8> {
    // Strip L prefix and quotes: L"..." -> ...
    let inner = if raw.starts_with("L\"") || raw.starts_with("L'") {
        &raw[2..raw.len() - 1]
    } else {
        &raw[1..raw.len() - 1]
    };
    let mut d = vec![];
    let mut it = inner.chars();
    while let Some(c) = it.next() {
        let cp = if c == '\\' {
            match it.next() {
                Some('n') => '\n' as u32,
                Some('t') => '\t' as u32,
                Some('r') => '\r' as u32,
                Some('0') => 0,
                Some('\\') => '\\' as u32,
                Some('"') => '"' as u32,
                Some('\'') => '\'' as u32,
                Some('x') => {
                    // \xHH 十六进制转义, 1-2 位
                    let mut val = 0u32;
                    for _ in 0..2 {
                        if let Some(h) = it.clone().next() {
                            if let Some(d) = h.to_digit(16) {
                                val = val * 16 + d;
                                it.next();
                            } else {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                    val
                },
                Some('u') => {
                    // \u{XXXX} 通用字符名 (C99), 1-6 位十六进制
                    let mut val = 0u32;
                    if it.next() == Some('{') {
                        for _ in 0..6 {
                            if let Some(h) = it.clone().next() {
                                if h == '}' {
                                    it.next();
                                    break;
                                }
                                if let Some(d) = h.to_digit(16) {
                                    val = val * 16 + d;
                                    it.next();
                                } else {
                                    break;
                                }
                            } else {
                                break;
                            }
                        }
                    }
                    val
                },
                Some('U') => {
                    // \UXXXXXXXX 8 位十六进制
                    let mut val = 0u32;
                    for _ in 0..8 {
                        if let Some(h) = it.clone().next() {
                            if let Some(d) = h.to_digit(16) {
                                val = val * 16 + d;
                                it.next();
                            } else {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                    val
                },
                Some(c) if ('0'..='7').contains(&c) => {
                    // \NNN 八进制转义, 1-3 位
                    let mut val = (c as u32) - ('0' as u32);
                    for _ in 0..2 {
                        if let Some(h) = it.clone().next() {
                            if ('0'..='7').contains(&h) {
                                val = val * 8 + ((h as u32) - ('0' as u32));
                                it.next();
                            } else {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                    val
                },
                Some(c) => wide_cp(c),
                None => '\\' as u32,
            }
        } else {
            wide_cp(c)
        };
        if short_wchar {
            // UTF-16LE: 2 bytes per code unit
            // For BMP (U+0000 to U+FFFF), encode directly
            // For supplementary characters, use surrogate pairs
            if cp <= 0xFFFF {
                d.extend_from_slice(&(cp as u16).to_le_bytes());
            } else {
                // Surrogate pair
                let cp = cp - 0x10000;
                let high = 0xD800 + (cp >> 10);
                let low = 0xDC00 + (cp & 0x3FF);
                d.extend_from_slice(&(high as u16).to_le_bytes());
                d.extend_from_slice(&(low as u16).to_le_bytes());
            }
        } else {
            // UTF-32LE: 4 bytes per code point
            d.extend_from_slice(&cp.to_le_bytes());
        }
    }
    // parse_wide_str 不添加 NUL 终止符, 与 parse_str 保持一致.
    // 调用方负责在拼接后的最终数据末尾补 NUL.
    d
}

/// Parse u"..." or u'...' char16_t literal to UTF-16LE bytes
fn parse_char16_str(raw: &str) -> Vec<u8> {
    // Strip u prefix and quotes: u"..." -> ...
    let inner = if raw.starts_with("u\"") || raw.starts_with("u'") {
        &raw[2..raw.len() - 1]
    } else {
        &raw[1..raw.len() - 1]
    };
    let mut d = vec![];
    let mut it = inner.chars();
    while let Some(c) = it.next() {
        let cp = if c == '\\' {
            match it.next() {
                Some('n') => '\n' as u32,
                Some('t') => '\t' as u32,
                Some('r') => '\r' as u32,
                Some('0') => 0,
                Some('\\') => '\\' as u32,
                Some('"') => '"' as u32,
                Some('\'') => '\'' as u32,
                Some('x') => {
                    let mut val = 0u32;
                    for _ in 0..2 {
                        if let Some(h) = it.clone().next() {
                            if let Some(d) = h.to_digit(16) {
                                val = val * 16 + d;
                                it.next();
                            } else {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                    val
                },
                Some('u') => {
                    let mut val = 0u32;
                    if it.next() == Some('{') {
                        for _ in 0..4 {
                            if let Some(h) = it.clone().next() {
                                if h == '}' {
                                    it.next();
                                    break;
                                }
                                if let Some(d) = h.to_digit(16) {
                                    val = val * 16 + d;
                                    it.next();
                                } else {
                                    break;
                                }
                            } else {
                                break;
                            }
                        }
                    }
                    val
                },
                Some(c) => wide_cp(c),
                None => '\\' as u32,
            }
        } else {
            wide_cp(c)
        };
        // Encode as UTF-16LE (char16_t = 2 bytes)
        if cp <= 0xFFFF {
            d.extend_from_slice(&(cp as u16).to_le_bytes());
        } else {
            // Surrogate pair for code points > 0xFFFF
            let cp = cp - 0x10000;
            let high = 0xD800 + (cp >> 10);
            let low = 0xDC00 + (cp & 0x3FF);
            d.extend_from_slice(&(high as u16).to_le_bytes());
            d.extend_from_slice(&(low as u16).to_le_bytes());
        }
    }
    // null terminator (2 bytes of zero)
    d.extend_from_slice(&0u16.to_le_bytes());
    d
}

/// Parse U"..." or U'...' char32_t literal to UTF-32LE bytes
fn parse_char32_str(raw: &str) -> Vec<u8> {
    // Strip U prefix and quotes: U"..." -> ...
    let inner = if raw.starts_with("U\"") || raw.starts_with("U'") {
        &raw[2..raw.len() - 1]
    } else {
        &raw[1..raw.len() - 1]
    };
    let mut d = vec![];
    let mut it = inner.chars();
    while let Some(c) = it.next() {
        let cp = if c == '\\' {
            match it.next() {
                Some('n') => '\n' as u32,
                Some('t') => '\t' as u32,
                Some('r') => '\r' as u32,
                Some('0') => 0,
                Some('\\') => '\\' as u32,
                Some('"') => '"' as u32,
                Some('\'') => '\'' as u32,
                Some('x') => {
                    let mut val = 0u32;
                    for _ in 0..2 {
                        if let Some(h) = it.clone().next() {
                            if let Some(d) = h.to_digit(16) {
                                val = val * 16 + d;
                                it.next();
                            } else {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                    val
                },
                Some('u') => {
                    let mut val = 0u32;
                    if it.next() == Some('{') {
                        for _ in 0..4 {
                            if let Some(h) = it.clone().next() {
                                if h == '}' {
                                    it.next();
                                    break;
                                }
                                if let Some(d) = h.to_digit(16) {
                                    val = val * 16 + d;
                                    it.next();
                                } else {
                                    break;
                                }
                            } else {
                                break;
                            }
                        }
                    }
                    val
                },
                Some('U') => {
                    let mut val = 0u32;
                    for _ in 0..8 {
                        if let Some(h) = it.clone().next() {
                            if let Some(d) = h.to_digit(16) {
                                val = val * 16 + d;
                                it.next();
                            } else {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                    val
                },
                Some(c) => wide_cp(c),
                None => '\\' as u32,
            }
        } else {
            wide_cp(c)
        };
        // Encode as UTF-32LE (char32_t = 4 bytes)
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
    // Parse each character (handling escape sequences) and combine
    let mut chars_bytes: Vec<i128> = Vec::new();
    let bytes = inner.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let ch = if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 1;
            match bytes[i] {
                b'n' => b'\n' as i128,
                b't' => b'\t' as i128,
                b'r' => b'\r' as i128,
                b'0' if i + 1 >= bytes.len() || !bytes[i + 1].is_ascii_digit() => 0,
                b'\\' => b'\\' as i128,
                b'\'' => b'\'' as i128,
                b'a' => 0x07,
                b'b' => 0x08,
                b'f' => 0x0c,
                b'v' => 0x0b,
                b'x' => {
                    // hex escape: \xNN
                    let mut val: i128 = 0;
                    i += 1;
                    while i < bytes.len() && bytes[i].is_ascii_hexdigit() {
                        val = val * 16
                            + (bytes[i] as i128
                                - if bytes[i] <= b'9' {
                                    b'0'
                                } else {
                                    (bytes[i] & 0xdf) - b'A' + 10
                                } as i128);
                        i += 1;
                    }
                    chars_bytes.push(val);
                    continue;
                },
                b'u' => {
                    // \uNNNN unicode escape
                    let mut val: i128 = 0;
                    i += 1;
                    let count = 4.min(bytes.len() - i);
                    for _ in 0..count {
                        if i < bytes.len() && bytes[i].is_ascii_hexdigit() {
                            val = val * 16
                                + (bytes[i] as i128
                                    - if bytes[i] <= b'9' {
                                        b'0'
                                    } else {
                                        (bytes[i] & 0xdf) - b'A' + 10
                                    } as i128);
                            i += 1;
                        }
                    }
                    chars_bytes.push(val);
                    continue;
                },
                b'U' => {
                    // \UNNNNNNNN unicode escape
                    let mut val: i128 = 0;
                    i += 1;
                    let count = 8.min(bytes.len() - i);
                    for _ in 0..count {
                        if i < bytes.len() && bytes[i].is_ascii_hexdigit() {
                            val = val * 16
                                + (bytes[i] as i128
                                    - if bytes[i] <= b'9' {
                                        b'0'
                                    } else {
                                        (bytes[i] & 0xdf) - b'A' + 10
                                    } as i128);
                            i += 1;
                        }
                    }
                    chars_bytes.push(val);
                    continue;
                },
                c if (b'0'..=b'7').contains(&c) => {
                    // octal escape: \NNN
                    let mut val: i128 = 0;
                    for _ in 0..3 {
                        if i < bytes.len() && bytes[i] >= b'0' && bytes[i] <= b'7' {
                            val = val * 8 + (bytes[i] - b'0') as i128;
                            i += 1;
                        } else {
                            break;
                        }
                    }
                    chars_bytes.push(val);
                    continue;
                },
                _ => bytes[i] as i128,
            }
        } else if bytes[i] == 0xEE && crate::preproc::pua_mapped_byte(bytes, i).is_some() {
            // 非法源字节的 PUA 占位 (U+E000+b): 还原原始字节
            let b = crate::preproc::pua_mapped_byte(bytes, i).unwrap();
            chars_bytes.push(b as i128);
            i += 3;
            continue;
        } else {
            bytes[i] as i128
        };
        chars_bytes.push(ch);
        i += 1;
    }
    if chars_bytes.is_empty() {
        return 0;
    }
    // Multi-character constant: big-endian concatenation
    // 'ab' = ('a' << 8) | 'b'
    let mut result: i128 = 0;
    for &ch in &chars_bytes {
        result = (result << 8) | (ch & 0xff);
    }
    result
}

/// Parse a C9 hexadecimal floating-point constant.
/// Format: [0x] hex_digits [.hex_digits] [p/P [+/-] decimal_exp]
/// Value = mantissa * 2^exponent
/// The input string may include the 0x prefix and type/imag suffixes.
fn parse_hex_float(s: &str) -> f64 {
    let s = s.trim();
    // Strip 0x/0X prefix
    let s = if s.starts_with("0x") || s.starts_with("0X") {
        &s[2..]
    } else {
        s
    };
    // Strip type suffixes (f/F/l/L) and imaginary suffixes (i/I/j/J)
    let s = s.trim_end_matches(['f', 'F', 'l', 'L', 'i', 'I', 'j', 'J']);

    // Split into mantissa and exponent at 'p'/'P'
    let (mantissa_str, exp_str) = if let Some(p_pos) = s.find(['p', 'P']) {
        (&s[..p_pos], Some(&s[p_pos + 1..]))
    } else {
        (s, None)
    };

    // Parse mantissa: integer_part.fractional_part (in hex)
    let (int_part, frac_part) = if let Some(dot_pos) = mantissa_str.find('.') {
        (&mantissa_str[..dot_pos], &mantissa_str[dot_pos + 1..])
    } else {
        (mantissa_str, "")
    };

    let mut mantissa: f64 = 0.0;
    // Parse integer part
    for ch in int_part.chars() {
        let digit = match ch {
            '0'..='9' => ch as u8 - b'0',
            'a'..='f' => ch as u8 - b'a' + 10,
            'A'..='F' => ch as u8 - b'A' + 10,
            '_' | '\'' => continue, // digit separators
            _ => break,
        };
        mantissa = mantissa * 16.0 + digit as f64;
    }
    // Parse fractional part
    let mut frac_scale = 1.0 / 16.0;
    for ch in frac_part.chars() {
        let digit = match ch {
            '0'..='9' => ch as u8 - b'0',
            'a'..='f' => ch as u8 - b'a' + 10,
            'A'..='F' => ch as u8 - b'A' + 10,
            '_' | '\'' => continue,
            _ => break,
        };
        mantissa += digit as f64 * frac_scale;
        frac_scale /= 16.0;
    }

    // Parse binary exponent
    let binary_exp: i32 = if let Some(exp_s) = exp_str {
        exp_s.parse().unwrap_or(0)
    } else {
        0
    };

    mantissa * (2.0f64).powi(binary_exp)
}

#[cfg(test)]
mod tests {
    use super::{parse_wide_str, strip_float_suffix};
    use crate::ast::Type;

    #[test]
    fn wide_str_ascii() {
        // L"a" -> 'a' 编码为 UTF-32LE 0x61 (不含 null, 由调用方添加)
        let bytes = parse_wide_str(r#"L"a""#, false);
        assert_eq!(bytes, vec![0x61, 0, 0, 0]);
    }

    #[test]
    fn float_literal_suffix_maps_to_type() {
        let cases = [
            ("1.5f", Type::Float),
            ("1.5F", Type::Float),
            ("1.5f16", Type::Float),
            ("1.5f32", Type::Float),
            ("1.5f64", Type::Double),
            // `_Float128` / `_Float128x` 是 binary128（113 位尾数），不是 x87
            // 80-bit 扩展精度 ⇒ 后缀必须与关键字 `_Float128` 的类型一致
            // （parser.rs 的类型映射同样是 Type::Float128）。
            ("1.5f128", Type::Float128),
            ("1.5f32x", Type::Double),
            ("1.5f64x", Type::LongDouble),
            ("1.5f128x", Type::Float128),
            ("1.5L", Type::LongDouble),
            // GCC 扩展 binary128 字面量后缀 q/Q
            ("1.5q", Type::Float128),
            ("1.5Q", Type::Float128),
        ];
        for (input, want) in cases {
            let (rest, ty) = strip_float_suffix(input).expect(input);
            assert_eq!(ty, want, "{input}");
            assert_eq!(rest, "1.5", "{input}: 后缀未正确剥离");
        }
        // 多字符后缀不可被单字符误剥: 1.5f128 不能当作 1.5f + 128
        assert_eq!(strip_float_suffix("1.5f128").unwrap().0, "1.5");
        // 无后缀返回 None (调用方据此回落为 double)
        assert!(strip_float_suffix("1.5").is_none());
    }

    #[test]
    fn wide_str_escape() {
        // L"\n" -> '\n' 编码为 0x0a (不含 null)
        let bytes = parse_wide_str(r#"L"\n""#, false);
        assert_eq!(bytes, vec![0x0a, 0, 0, 0]);
    }

    #[test]
    fn wide_str_unicode() {
        // L"\u{e9}" -> U+00E9 (UTF-32LE: e9 00 00 00) (不含 null)
        let bytes = parse_wide_str(r#"L"\u{e9}""#, false);
        assert_eq!(bytes, vec![0xe9, 0, 0, 0]);
    }

    #[test]
    fn wide_str_multiple_chars() {
        // L"abc" -> 3 字符, 各 4 字节 (不含 null)
        let bytes = parse_wide_str(r#"L"abc""#, false);
        assert_eq!(bytes.len(), 12);
        assert_eq!(&bytes[0..4], &[0x61, 0, 0, 0]);
        assert_eq!(&bytes[4..8], &[0x62, 0, 0, 0]);
        assert_eq!(&bytes[8..12], &[0x63, 0, 0, 0]);
    }

    #[test]
    fn local_var_quals_preserve_pointer_volatile() {
        let src = "void f(void) { const int *volatile p = 0; const int *q = 0; }";
        let (prog, diags) = super::parse(src.as_bytes(), "t.c");
        assert!(diags.is_empty(), "不该有诊断: {:?}", diags);
        let f = prog
            .decls
            .iter()
            .find_map(|d| match d {
                crate::ast::Decl::Func(f) => Some(f),
                _ => None,
            })
            .expect("函数声明");
        let vars: Vec<_> = f
            .body
            .as_ref()
            .unwrap()
            .items
            .iter()
            .filter_map(|item| match item {
                crate::ast::BlockItem::Decl(crate::ast::Decl::Var(v)) => Some(v),
                _ => None,
            })
            .collect();
        assert!(vars[0].quals.is_volatile(), "指针本身的 volatile 不能丢");
        assert!(!vars[1].quals.is_volatile(), "所指对象的 const 不是指针 volatile");
    }

    /// 形参的 `quals` 必须真的被填上。
    ///
    /// 为什么单独钉这一条：六个 `Param { ... }` 构造点曾经全部硬写
    /// `quals: QualifierFlags::NONE`，于是四个消费者（`opt.rs::func_refs_volatile`、
    /// `ast_gvn.rs` 的 volatile 门、`loop_opt.rs`、`ssa/build.rs` 的 `param_quals`）
    /// 读的是一个**恒空**字段 —— 判据存在但永不成立，比没有判据更难发现。
    /// 口径与局部变量一致：属于指针本身的才算（`*` 之后的 `decl_quals`），
    /// 属于所指对象的走 `Type::Ptr(QualType{quals})` 那条道。
    #[test]
    fn param_quals_records_the_pointer_distinction() {
        let src = "void f(volatile int n, volatile int *p, int *volatile q, volatile int a[]) {}\n";
        let (prog, diags) = super::parse(src.as_bytes(), "t.c");
        assert!(diags.is_empty(), "不该有诊断: {:?}", diags);
        let fd = prog
            .decls
            .iter()
            .find_map(|d| match d {
                crate::ast::Decl::Func(f) => Some(f),
                _ => None,
            })
            .expect("函数声明");
        let got: Vec<bool> = fd.params.iter().map(|p| p.quals.is_volatile()).collect();
        assert_eq!(
            got,
            vec![true, false, true, false],
            "n=对象 volatile ⇒ 算；*p=所指 volatile ⇒ 不算；*volatile q=指针 volatile ⇒ 算；\
             a[] 退化成指针 ⇒ 不算"
        );
    }
}
