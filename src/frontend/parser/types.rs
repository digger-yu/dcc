// src/parser.rs - 语法分析
// 解析器把 token 流构造成 AST。
// 递归下降 + Pratt 表达式解析。

use crate::ast::*;
use crate::const_eval::{self, ConstEvalError};
use crate::diagnostics::{Diagnostic, Span};
use crate::symbol::Sym;
use crate::tokens::{Lexer, Tok, TokKind};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// 解析后的 GNU 属性
#[derive(Default, Clone)]
struct ParsedAttrs {
    section: Option<String>,
    alignment: Option<usize>,
    /// `D767`：只吃 `_Alignas` 的那枚**索取值**（同一条声明里多枚取最大）。
    /// `alignment` 会把 `__attribute__((aligned(N)))` 也并进来，而 gcc 的「不许降低」那一问
    /// 只看 `_Alignas` 与类型天然对齐（实测 `_Alignas(1) int v __attribute__((aligned(8)));`
    /// 照样交一句、`_Alignas(8) int v __attribute__((aligned(1)));` 干净）。
    alignas_asked: Option<usize>,
    /// `D802`：这一条声明里**写过**一枚带括号的 `_Alignas`/`alignas`（与索取值无关）。
    /// 「贴函数 declarator」那一问只看「写过没有」：实测 `_Alignas(0) void f(void);` gcc 仍交
    /// `alignment specified for function ‘f’`（`1:18`、`rc=1` 不落产物），而 🟢 `D766` 那格让 `0` 在**对象**那一侧闭嘴。
    /// 不带括号的一形不记（那一形由 🟢 `D809` 的 `d809_emit_expected_lparen` 交
    /// `expected ‘(’ before …` ⇒ 与「写过带括号」这一笔无关）。
    alignas_written: bool,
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
    // 20000120-2.c: GNU89 inline 只是内联副本，随后的普通定义不算 redefinition
    pub gnu89_inline: bool,
    /// #pragma pack 变更历史: (行号, 新对齐). 供 struct 布局按位置查询
    pub pack_history: Vec<(u32, Option<usize>)>,
    /// #pragma weak 记录的弱符号集合
    pub weak_symbols: std::collections::HashSet<String>,
    /// `-Wint-truncation`: 整数截断警告
    pub warn_int_truncation: bool,
    /// `-Wint-conversion`: 整数↔指针隐式转换警告
    pub warn_int_conversion: bool,
    /// `-Wno-incompatible-pointer-types`: 关闭**指针↔指针**那一族的类别转换诊断
    /// （`E1205` 传参那一句 / `E1207` return 那一句）。GCC 14+ 把这一族从 warning 升成
    /// permerror，内核构建正是用这个旗标关掉的；整数↔指针那一族（`-Wint-conversion`）
    /// 不受它影响。用「抑制」命名，`Default` 下诊断保持开启。
    pub suppress_incompatible_ptr_types: bool,
    /// C23 模式 (-std=c23/gnu23): bool/true/false/alignas/thread_local/
    /// typeof_unqual 等 C23 关键字生效; 非 C23 模式保持普通标识符语义
    /// (兼容 `typedef _Bool bool;` 与 gnu11 内核代码)
    pub is_c23: bool,
    /// C89/GNU89 档（只看 `-std`，**不**掺 `permissive`）：🔴 `D864` 那一族「C99 才有的写法」的唯一旗。
    /// 实测宿主 gcc 15.3.0：`for (int i = 0; …)` 在 `c89`/`gnu89`/`iso9899:1990` 三档都是
    /// `error: ‘for’ loop initial declarations are only allowed in C99 or C11 mode`、`rc=1` 不落产物，
    /// 且 `-fpermissive` **不降它**（与 `allow_implicit_function_decl` 那一族的分岔方式不同）。
    pub c89_mode: bool,
    /// 🔴 `D919`：函数**返回类型**那一格的顶层 qual 按档折法（只看 `-std`，`permissive` 不参与）。
    /// 档位线实测在 **C99 与 C11 之间**（`.work_tmp/st_d919/yy_pre_*.jsonl` 七档：前三档问、
    /// C11/C17 只问 `_Atomic`、C23 两档一字不问）⇒ 现有的 `is_c23`/`c89_mode` 两枚都盖不住这条线。
    pub ret_qual_fold: crate::cli::RetQualFold,
    /// C89/GNU89 或 `-fpermissive`: 允许隐式函数声明降级为 int。
    pub allow_implicit_function_decl: bool,
    /// GNU 模式或 `-fpermissive`: 允许隐式 int 返回类型
    /// (如 `foo(x) { ... }` 等价于 `int foo(x) { ... }`).
    pub allow_implicit_int: bool,
    /// 🔴 `-Wno-implicit-function-declaration`：`D805` 那一句（`E0017 implicit declaration of
    /// function`）**整句不问**。宿主 gcc 实测（13.3.0 与 14/15 同口径）：这一族在 C99+ 默认按
    /// error 交，但 `-Wno-` 能把它关成**一句话都不交**且 `rc=0` 落产物。
    /// 用「抑制」而非「开启」命名：`Default` 下仍是发射，与 `suppress_return_mismatch` 同一约定
    /// —— 否则所有 `..Default::default()` 的单测会静默掉这一句。
    pub suppress_implicit_function_decl: bool,
    /// 🔴 `-Wno-implicit-int`：同理，`D721` 那句（`E1152 type defaults to ‘int’`）整句不问。
    pub suppress_implicit_int: bool,
    /// `-Wimplicit-fallthrough`: switch case 隐式贯穿警告
    pub warn_implicit_fallthrough: bool,
    /// `-Wno-return-mismatch`: 关闭 return 值与返回类型不匹配的诊断。
    /// 用「抑制」而非「开启」命名，使 `Default` 下诊断保持开启。
    pub suppress_return_mismatch: bool,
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
    /// 🔴 `D980`：目标本身。说明符那一族的**目标支持表**按它问「这枚拼写在不在位」——
    /// 实测三枚宿主（本机 15.3.0 ＋ 交叉 15.2.0）（x86-64 / aarch64 / riscv64）：`__float128` 只在 x86-64 在位，
    /// `_Decimal32`/`_Decimal64`/`_Decimal128` 在 riscv64 不支持。与 🟢 `D978`
    /// （这枚拼写**是不是**类型名）与 🟢 `D979`（`_Float128x` 三目标**都不**支持）各自一户。
    pub arch: crate::cli::Arch,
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
        // `D767`：索取值取最大，不许被属性或后一枚说明符覆盖（实测 gcc 逐枚各问，最终比的是最大值）。
        if let Some(o) = other.alignas_asked {
            self.alignas_asked = Some(self.alignas_asked.unwrap_or(0).max(o));
        }
        // `D802`：「写过」是永不清除的一笔（与属性那枚 `alignment` 无关，只吃 `_Alignas` 那一族）。
        mb!(alignas_written);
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
    /// 🔴 `D937`：本条声明的说明符序列里**写过** `typedef`，不管它排在类型说明符之前还是之后。
    /// 站点原先只有串首那一枚 `typedef` 能折成 typedef（`parse_decl_body` 那一臂自己 `advance()`），
    /// 于是 `int typedef g;` 那一族把 `typedef` 留在流上当名字位读 ⇒ 过拒真程序。
    /// 这一枚旗住在 `StorageClass` 里而不是 `self` 上：声明符那一圈会再进 `parse_type_mode`
    /// （形参位、`_BitInt(typeof …)`），住在 `self` 上会被嵌套那一圈的账洗掉，而 `decl_storage`
    /// 在**本条声明**读完说明符时就被抄成局部 `storage`（实测读点见漏斗）。
    is_typedef: bool,
    /// 🔴 `D939`：本条声明的说明符串里**已经交过** `multiple storage classes` 那一问。
    /// gcc 在 [`gcc/c/c-decl.cc`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L5636) 之前就把
    /// `decl_specs.error` 立起来，于是「typedef 带初值」那一句**不再问**（实测
    /// `static typedef int s2 = 1;` 只交一句、`rc=1`）⇒ 本句读这一格挡自己一遍。
    scspec_in_error: bool,
    /// `D778`：这一枚 `_Thread_local` 是不是**写成 `__thread`** 的。gcc 那句点名的拼法：
    /// `__thread` 写 `‘__thread’`，而 C23 的 `thread_local` 也写 `‘_Thread_local’`（实测，见 D679 那条同格记录）。
    tls_named_thread: bool,
    /// `D719`：本条声明**幸存的那枚** storage class。说明符读完那一刻从 `spec_storage_run.seen`
    /// 抄一份下来 —— 函数那一臂的读者跑在**函数体之后**，那时 `spec_storage_run` 已被体内
    /// 那几条声明重置（实测：`void f(void){ register int r; }` 直接读 self 会凭空多交一句
    /// `function definition declared ‘register’`）。四枚布尔只说「写过」、不说「谁幸存」
    /// ⇒ `static register` 与 `register static` 答案相反，只能靠这一格分。
    survivor: Option<SpecStorageClass>,
}

/// `D788`：那句的**唯一一份**底文（gcc 的措辞）。无消息那一形交整句，带消息那一形在它后面接
/// `: "msg"`；E0011 那一臂（条件折不出）的默认文本也读这一枚 ⇒ 同一句底文不许两处各写一遍。
const D788_ASSERT_BASE: &str = "static assertion failed";

/// `D718`：推导位上站着的那一枚 token 是哪一族（同一座、同一判据，两句措辞换 token）。
#[derive(Clone, Copy, PartialEq)]
enum DeducedAutoKind {
    Std, // C23 的 `auto`（attrs 可夹在名字前后）
    Gnu, // GNU 的 `__auto_type`（不认 attrs 那一格）
}

/// D678：一枚 token 在「既没有类型、也没有声明符的那条空声明」这一问里算哪一类说明符。
#[derive(Clone, Copy, PartialEq)]
enum EmptyDeclRole {
    Storage,     // typedef / extern / static / register / auto
    Inline,      // inline（词法器已把 `__inline` / `__inline__` 折进同一枚 token）
    Qualifier,   // const / volatile / restrict / _Atomic
    ThreadLocal, // `_Thread_local` / `__thread`（只有这两枚 spelling 真走得到 Ident 臂）
    NotSpec,     // 其余一切 ⇒ 这一问不成立
}

/// D678 那几句报文的全部形状（措辞只住在 [`Parser::empty_decl_msg`] 一处）。
enum EmptyDeclMsg {
    UselessStorage,
    UselessQualifier,
    UselessThreadLocal(String),
    FileScope(String),
    InEmptyDecl(String),
}

/// D679：「这一串声明说明符里至多一枚 storage class」那张相容表里的五枚**真** storage class。
/// `inline`、`_Noreturn` 与四枚限定符都不在内（实测 `extern inline` / `static inline` /
/// `static const volatile` 一枚都不撞，即它们**不占名额**）。
#[derive(Clone, Copy, PartialEq)]
enum SpecStorageClass {
    Auto,
    Extern,
    Register,
    Static,
    Typedef,
}

/// D679 那张相容表的全部句子（措辞只住在 [`Parser::storage_class_combo_msg`] 一处）。
/// 每一枚都是**实测**量出来的：`b/c1.sh`+`c2.sh`+`c3.sh`，逐字同
/// `gcc -std=gnu11 -Wall -c`（那对引号是 gcc 自己的 U+2018/U+2019）。
enum SpecStorageCombo {
    /// 同一枚真 storage class 写了两遍
    Duplicate(String),
    /// `_Thread_local` / `__thread` / C23 `thread_local` 任两枚（混拼写也算）⇒ gcc 只交固定那一句
    DuplicateThread,
    /// GNU 那一枚拼写写在 `extern` 或 `static` **之前**
    ThreadBefore(&'static str),
    /// 两枚**不同**的真 storage class
    Multiple,
    /// thread 那一族撞 `auto` / `register` / `typedef`（报文里用的是**已写下**的那枚 thread 拼写）
    ThreadWith(String, String),
}

/// D679 相容表的状态，逐枚照 gcc `struct c_declspecs` 里与之对应的那三枚
/// (`storage_class` / `thread_p` / `thread_gnu_p`，判据在 `gcc/c/c-decl.cc` 的
/// `declspecs_add_scspec`)。`seen` 只留**第一枚**真 storage class —— gcc 在两枚不同时
/// 不覆盖它，于是其后每一枚都再撞一次 `multiple`（实测 `static extern register` 两句 multiple）。
/// `thread` 存原拼写：`__thread` 走 `ThreadBefore`，其余两枚拼写走 `_Thread_local` 那一句。
/// `closed` 是形参位那条整串回放腿留下的记号：回放已答完整串 ⇒ 随后逐枚记账只更状态。
#[derive(Default)]
struct SpecStorageRun {
    seen: Option<SpecStorageClass>,
    thread: Option<String>,
    closed: bool,
}

/// D680：「这一位的说明符集合里有没有这一枚 storage class」里的那一位。
/// 两位的允许集合**不同**（`.work_tmp/st_d680/b/` 实测）：形参位只收 `register`（C99 6.7.1/2），
/// 成员位一枚都不收 ⇒ 位置跟着判据走，不留布尔旗。
#[derive(Clone, Copy, PartialEq)]
enum StorageSpecSite {
    Param,
    Field,
}

/// `D719`：文件作用域写 `register` 那一问的**那一位**。三档按 gcc 的三个交句处划
///（`.work_tmp/st_d719/b/c1.sh` 实测）：对象位那一句出自输出期（`varasm.cc:1515`，
/// 且带 `__asm__("rN")` 绑定的那一枚**豁免**）、函数原型那一句出自
/// `c-decl.cc:8133`、函数**定义**那一句出自同一函数的 `…:7098`（措辞换向、且没有名字）。
enum RegisterDeclSite {
    Object,
    FuncProto,
    FuncDef,
}

/// D691：位域那一枚的**类型**在 gcc 的 `check_bitfield_type_and_width` 里属于哪一族。
/// 三格都是实测出来的，不是设计出来的：
/// `Prec(n)` = `INTEGER`/`BOOLEAN`/`ENUMERAL`/`BITINT` 四族之一，n 是 gcc 的 `TYPE_PRECISION`；
/// `Invalid` = 其余（浮点/复数/指针/数组/向量/类/`void`/函数）⇒ gcc 交 `has invalid type`
/// 并把类型换成 `unsigned int` **继续问下一格**（实测 `b/c2.sh` 的 O3 一形两句）；
/// `Undecided` = `Type::Named`（没折开的名字）⇒ 语法层猜不出族，两句都不交，同 `D685` 那一格。
enum BitfieldTypeFace {
    Prec(u32),
    Invalid,
    Undecided,
}

/// D698：枚数列表的文法停在**哪一位**。gcc 在那一串上等的是两枚不同的东西，
/// 句子的主干也跟着换（实测 `.work_tmp/st_d698/b/c1.sh`+`c2.sh`）：
/// `Identifier` = 一枚枚数的名字位；`CommaOrBrace` = 一枚枚数之后、等 `,` 或 `}` 的那一位。
/// 第三位不是「另一种 token」而是 EOF：那时 gcc 换的是**句尾**（`… at end of input`）。
#[derive(Clone, Copy)]
enum EnumSlip {
    Identifier,
    CommaOrBrace,
}

/// D711：一枚类体交给 `detect_field_duplicates` 的那本**名册**。gcc 走的是 `TYPE_FIELDS`
/// 那条 `DECL_CHAIN`，每一枚成员在它那里只有三种样子（
/// [`gcc/c/c-decl.cc:9132`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L9132)）：
/// 有名（撞名就问）、无名且类型是聚合体（把内层那条链**并进同一本账**）、
/// 无名又不是聚合体（匿名位域那一种 —— 两支都不走，但仍占一格名额）。
/// 「`struct T { struct Q { … }; };` 这种什么也没声明的成员」gcc 根本不放进 fieldlist
/// （实测它在那里只交一句 `declaration does not declare anything`）⇒ 本站**不记**它，
/// 既不算名额也不并账（实测 `b/c1.sh` 的 N6/N7：记了就会多交一句）。
enum MemberNames {
    Named(String, Span),
    Anon(Vec<MemberNames>),
    Nameless,
}

/// 沿初值指定位走下去时，一枚叶子那一格的三种下场（`F34`/`F37`/`F39`/`F41` 实测出来的分别）：
/// `Slot` = 走到了一格真实的类型，值那一侧照着它走；`Fall` = **走错了**（本座已按 🔴 `D883`/
/// 🔴 `D884`/🟢 `D865` 交句），链上余下的步不再问，但值那一侧的花括号照旧要问，只是改用 `Fall`
/// 里那一格（实测规矩见 `d879_fall`）；`Halt` = 这一格查不出成员（只有 tag、名册是空的），
/// 值那一侧也不走（实测 `F39`：里侧的 `[0]` 不问，那一族是 ⚪ `D889` 的 `extra brace group`）。
enum D879Slot {
    Slot(Type),
    Fall(Type),
    Halt,
}
/// 🔴 `D895`：名册上这一枚名字**是什么种类**。gcc 的「按不同种类重声明」那一问就按这四格分：
/// 同种类（🔴 `D896` 那一问）与跨种类（本枚）两回事，tag 与记录成员/label 那些名字空间根本不在这张表上。
#[derive(Clone, Copy, PartialEq, Debug)]
enum D895Kind {
    Typedef,
    Object,
    Func,
    EnumConst,
}

/// 枚举定义表项: (常量名, 值) 列表 + C23 可选底层类型
type EnumDef = (Arc<Vec<(String, i64)>>, Option<TyBox>);

/// 分层作用域链: 替代每次块边界 clone 整个 HashMap 的高开销方案.
/// 进入块时 push 空层, 退出时 pop; 查找从内向外搜索.
struct ScopeChain {
    scopes: Vec<HashMap<String, Type>>,
    /// 🔴 `D896`：每一层的**块身份**（一枚单调递增的号）。只按深度判「是不是同一作用域」会撞车：
    /// 实测两枚**兄弟** `for` 的 init 块各自写 `{ struct sd s = …; }` 与 `{ struct sid s = …; }`
    /// 时深度相同 ⇒ 本站误报 `conflicting types for ‘s’` = 过拒真程序（integration 的
    /// `va_arg_*` 那一族当场照出来）。名字永远不回收，所以号必须不重复。
    ids: Vec<usize>,
    next_id: usize,
}

impl ScopeChain {
    fn new() -> Self {
        Self {
            scopes: vec![HashMap::new()],
            ids: vec![0],
            next_id: 1,
        }
    }
    /// 当前那一层的块身份（🔴 `D895`/🔴 `D896` 的作用域那一格读它）。
    fn cur_id(&self) -> usize {
        *self.ids.last().unwrap_or(&0)
    }
    /// `D789`：一枚块身份是否**仍在作用域栈上**（出块的层已 pop）。对齐名字表用它
    /// 挑「当前还看得见的那一枚声明」，因此不必给每个 pop 钩子加一份回滚表。
    fn has_scope(&self, id: usize) -> bool {
        self.ids.contains(&id)
    }
    fn insert(&mut self, key: String, val: Type) {
        self.scopes.last_mut().unwrap().insert(key, val);
    }
    /// 🔴 `D937`：退回**当前这一层**刚写下的一枚绑定（遮蔽外层的同名实体时只退自己那一枚）。
    fn remove(&mut self, key: &str) {
        if let Some(top) = self.scopes.last_mut() {
            top.remove(key);
        }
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
        self.ids.push(self.next_id);
        self.next_id += 1;
    }
    /// 当前作用域深度（全局层 = 1）。给 `var_quals` 的遮蔽判据用。
    fn depth(&self) -> usize {
        self.scopes.len()
    }
    fn pop_scope(&mut self) {
        if self.scopes.len() > 1 {
            self.scopes.pop();
            self.ids.pop();
        }
    }
    fn clear(&mut self) {
        self.scopes.clear();
        self.scopes.push(HashMap::new());
        self.ids.truncate(1);
        self.ids[0] = 0;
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
        self.ids.truncate(1);
        self.ids[0] = 0;
    }
    /// 🔴 `D925`：快照要带上**块身份**那一本号 —— 还原回去的是同一枚块，号必须照旧。
    /// 先前按「另一次读法」重发号，实测一枚块作用域的函数声明（GNU 嵌套那一族的路径）过后再写的
    /// 声明就换了一格 ⇒ `void f(void){ int g; void g(void); }` 一句不交（gcc 两句而本站 `rc=0`
    /// 落产物 = 假收非法程序；实测 `W12`/`W7`/`AA3`/`AA4` 四形同因）。
    fn snapshot(&self) -> (Vec<HashMap<String, Type>>, Vec<usize>) {
        (self.scopes.clone(), self.ids.clone())
    }
    fn restore(&mut self, snapshot: (Vec<HashMap<String, Type>>, Vec<usize>)) {
        self.scopes = snapshot.0;
        self.ids = snapshot.1;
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
    /// 每一行的首字节偏移（0-based，`[0]` = 第 1 行）。
    /// `is_attribute_stmt` 要按 `span.line/col` 回到源码字节位置；旧写法每次都从
    /// 文件头数到目标行，单次 O(文件大小)、整 TU O(n²)
    /// （`kernel/sched/fair.i -fsyntax-only` 里 25% 样本落在这一枚函数上）。
    src_line_starts: Vec<u32>,
    cur: Tok,
    peek: Tok,
    diags: Vec<Diagnostic>,
    finished: bool,
    typedefs: HashMap<String, Type>,
    struct_defs: HashMap<String, StructDefRecord>,
    enum_defs: HashMap<String, EnumDef>,
    enum_consts: HashMap<String, (i64, Type)>, // 枚举常量: 值 + C23 底层类型
    locals: ScopeChain,                        // 分层作用域链 (替代单 HashMap + clone)
    /// 🔴 `D999`：本枚函数的**形参**名 → 它自己那一层的顶层 qual。`var_quals` 那本只记对象声明符，
    /// 形参从来没进过任何一本 ⇒ 宿主 `readonly_error` 的 `PARM_DECL` 那一支（«… of read-only parameter»）
    /// 在本站无处可问。与 `var_quals` 同一条命：函数入口清一本。
    d999_param_quals: HashMap<String, crate::ast::QualifierFlags>,
    /// 🔴 `D863`：本枚**正在解析**的函数的返回类型 + declarator 名字位。
    /// 真源 [`gcc/c/c-typeck.cc:12836`](file:///root/gcc-15.3.0/gcc/c/c-typeck.cc#L12836) 一开头就取
    /// `TREE_TYPE (TREE_TYPE (current_function_decl))`，伴句落 `DECL_SOURCE_LOCATION (current_function_decl)`
    /// （[`…:12876`](file:///root/gcc-15.3.0/gcc/c/c-typeck.cc#L12876)）⇒ 两格同源，记成一格。
    /// 保存/恢复与 `current_function` 同轨（三枚入口四枚出口），嵌套函数出去后父体那一本照旧。
    d863_ret: Option<(crate::ast::Type, Span)>,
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
    /// `D785`：对象名 → **声明之后**那一枚生效对齐。`const_eval` 的 `AlignofExpr` 只看
    /// `Type::align()`，与 `VarDecl.alignment` 之间没有通路 ⇒ 与 `func_alignments` 同一路子：
    /// 解析期把 `__alignof__(对象)` 直接折成字面量。
    /// `D789`：值改成**按块身份叠层** `(scope_id, align)`。平表按名字覆盖会让块内的同名
    /// 声明把块外那一枚永久改写（`char c; { _Alignas(64) char c; }` 出块后 gcc 答 1、
    /// 修前答 64）；读侧只认 `locals` 作用域栈里仍活着的那一层，块退出无需显式回滚。
    var_alignments: HashMap<String, Vec<(usize, usize)>>,
    /// `D790`：typedef 名 → 该别名声明时写下的 `aligned(N)`。贴在 typedef 上的属性既
    /// 不进 `Type`（类型没有对齐槽），也不进对象表（`Decl::Typedef` 不是 `Decl::Var`），
    /// 于是 `typedef int A[4] __attribute__((aligned(2))); A z;` 的 `__alignof__(z)`
    /// 落回类型天然的 4（gcc 答 2）。引用别名时把它喂进 `decl_attrs.alignment`，让
    /// `d785` 那句 `v.alignment.unwrap_or(...)` 原样给出 2（不许改成 `max`）。
    typedef_alignments: HashMap<String, usize>,
    func_decl_attrs: HashMap<String, ParsedAttrs>, // 函数名 → 声明时的属性 (用于继承到定义)
    nodiscard_fns: HashSet<String>,                // C23 [[nodiscard]] 函数名集合
    in_function: bool,                             // 是否在函数体内
    // 🔴 `D828`：名字查找那一问的三本账（实测宿主 gcc 15.3.0 逐档同判、不是 permerror）。
    // `d828_func_reported` = **本函数**里已报过的名 ⇒ 每函数每名一句；函数出体时整本退回
    // （嵌套函数各自一本，与 `current_function` 同一位保存/恢复）。
    d828_func_reported: HashSet<String>,
    // `d828_poisoned` = 在**文件作用域**报过的那枚名字 ⇒ gcc 之后在全 TU 闭嘴（实测
    // `int v = zz; int f(void){ return zz; }` 只一句；反向 `int f(void){return zz;} int v = zz;` 两句）。
    d828_poisoned: HashSet<String>,
    // `d828_note_spent` = 那句 `note: each undeclared identifier is reported only once …` 伴句
    // 只在**本 TU 第一枚函数体内**的报句后面出现（实测三函数同形只有第一枚带伴句）。
    d828_note_spent: bool,
    // `d828_proto_params` = 正在解析的那一枚形参表里**已经写过**的形参名（形参的 VLA 边界要能看到先行的形参）。
    d828_proto_params: HashSet<String>,
    // 🔴 `D864`：`use option ‘-std=c99’…` 那枚伴句全 TU 只配第一句（实测同 gcc）。
    d864_note_spent: bool,
    // 🔴 `D861`：写下过**空括号** `[]` 的那几枚名字（对象名与 typedef 名同桌）。`[]` 与 GNU 的
    // `[0]` 在 `Type::Array(_, ArraySize::Const(0))` 里同形（同 🟢 `D693` 那一格同一道坎）⇒
    // 只能按「写下的那一面」记。补上真边界或吃到初值 ⇒ 同名**退账**（实测
    // `extern int arr[]; int arr[10]; int f(void){ return sizeof arr; }` 两侧同收、
    // `int a[] = {1,2};` 同收，而 `extern int arr[]; int f(void){ return sizeof arr; } int arr[10];`
    // 照拒 ⇒ 这一问按**使用点**答、不推到 TU 末尾 ⇒ 与 🟢 `D692` 那本 deferred 账不同形）。
    // 🔴 `D895`：一枚名子在**同一作用域**里换了种类重声明那一问的账：种类、那一枚名子的落点、
    // gcc 伴句里要打的类型拼法、它是不是**定义**（`previous definition` vs `declaration` 按实测分），
    // 以及登记时的作用域深度（遮蔽那一面必须不问：`E12`/`E13`/`G4` 实测两侧同收）。
    // 🔴 `D896` 站把**类型本身**也记进同一张账（第六格）：同一作用域、同一种类而类型冲突那一问
    // 要有先前的 `Type` 才能判相容（实测 `int v; int v[2];` 问、`extern int a[]; int a[3];` 不问），
    // 而 `locals`/`globals`/`typedefs` 三张名册在声明符臂上**先写后问** ⇒ 拿不到先前那一枚。
    d895_kind: HashMap<String, Vec<(D895Kind, Span, String, bool, String, Type)>>,
    // 🔴 `D896`：**对象/函数**那一族的**主账**（同一作用域里第一次登记的那一枚类型与落点）。
    // 实测两问读的是**不同的账**：`conflicting types` 的伴句永远点**第一枚**
    // （`int v; long v; float v;` 两句都点 1:5 的 ‘int’，`int v; long v; long v;` 第二轮还问），
    // 而 `redeclared as different kind of symbol`（🟢 `D895`）点**最新一枚**
    // （`int v; long v; typedef int v;` 的伴句点 1:13 的 ‘long int’）。typedef 一族反过来：
    // `typedef int T; typedef long T; typedef float T;` 的伴句点 1:29 的 ‘T’ {aka ‘long int’} ⇒ 读最新一枚，
    // 因此那一族仍走上面那张账，本张只收 Object/Func。
    d896_main: HashMap<String, Vec<(D895Kind, Span, String, bool, String, Type)>>,
    /// 🔴 `D896` 第四格：`f()` 这一枚括号**什么参数都没写**。实测 gcc 只在**非 C23** 档把它当
    /// 「不规定参数」⇒ 与任何原型相容（`void f(); void f(int);` 在 `-std=gnu89` 收、在
    /// `-std=gnu23` 交两句；libiberty `getcwd.c` 的 `extern char *getwd ();` 同）。两枚事实分开记：
    /// 刚读过的这一枚形参表（`d896_params_unspecified`，由 `parse_params_inner` 的五条归途写）与
    /// 先前那枚已经写下空括号的函数名（本张名册）。
    d896_unspec_proto: HashSet<String>,
    d896_params_unspecified: bool,
    /// 🔴 `D1012`：名子 → **最近一次**写下它的声明 `(名子落点, 参数表那三态, 是否 `...` 收尾)`。
    /// 三态：`0` 写了原型（`(void)` 或带类型清单）／`1` 空括号 `()` 写的／`2` K&R 老式清单。
    /// `1` 只在非 `gnu23` 档不规定参数，`2` **任何档**都不规定（实测 `P5` 与 `P16` 两形分岔）。
    /// 函数设计符与「指针指函数」两种都记；后写覆盖先写（实测 `P19`/`P22` 的伴句都点最近那一枚）。
    d1012_decls: HashMap<String, (Span, u8, bool)>,
    unspec_func_typedefs: HashSet<String>,
    /// 🔴 `D1024` 的伴句落点账：名子 → 逐枚**形参类型自己**的起点（实测 `void h(int);` 的
    /// «expected ‘int’ …» 落 `int` 那一枚 token；`void h(int a){}` 的定义臂同样落类型不落名子）。
    d1024_params: HashMap<String, Vec<Span>>,
    /// 🔴 `D860`/🔴 `D911`/🔴 `D912`：一枚函数里的 **label 名册**（定义 `(名子, 落点)` 与用到
    /// `(名子, 落点)`）。从前根本没有这张名册 ⇒ 三族全哑：用到没定义那一句只在发射期自家报
    /// （🔴 `D860`）、同名 label 定义两次一句不交（🔴 `D911`）、`case`/`default` 出格一句不交
    /// （🔴 `D912`）。名册**按函数**：实测同名 label 在两枚函数里各算一枚互不见（`D3`/`D6`），而
    /// **兄弟块**里同名照样 duplicate（`D2`）⇒ 那一格作用域是函数而不是块。
    d911_labels: Vec<(Vec<(String, Span)>, Vec<(String, Span)>)>,
    /// 🟢 GNU `__label__`：声明过的标签**局部到那个块**，兄弟块可以各自重开同名
    /// （内核 `__get_user` 一族在每个宏展开里都 `__label__ local_label;`，函数级判重会把
    /// 第二个展开当成重复定义 ⇒ 整枚 `kernel/sched/core.i` 编不动）。没声明过的标签仍按上面
    /// 那本函数作用域名册算（`D2` 那格「兄弟块同名重复」不变）。
    /// 记 `(声明时的作用域深度, 名子, 实例号)`：深度回退即失效，同名逐块各一枚实例。
    d911_block_labels: Vec<(usize, String, u32)>,
    /// 实例号 → 该实例第一枚定义落点（`duplicate label` 的伴句要用）。
    d911_block_label_first: HashMap<u32, Span>,
    /// 已经落过定义的实例号（同一实例的第二枚定义才是真重复）。
    d911_block_label_defs: HashSet<u32>,
    d911_block_label_next: u32,
    /// 🔴 `D899`：**主账那一枚的顶层限定符**。本站的 `Type` 不装顶层 qual（`const int v;` 折成
    /// `Type::Int`），而 gcc 要把「种类没换、只有顶层 qual 不同」那一问交成另一句
    /// `conflicting type qualifiers for ‘X’`（实测 `Q1`-`Q4`/`Q8`/`Q19`/`Q20`，两档同读，
    /// 本站修前**两句都不交、`rc=0` 落产物**）。qual 的事实从 `var_quals` 取（那一本正是
    /// 说明符 + declarator 两层的与，指针那一位只取 declarator 层 ⇒ 与实测 `Q21` 同判据）。
    /// 与 `d896_main` **同一个变更点、同一条「合上才挪、冲突不挪」**。
    d899_main_quals: HashMap<String, Vec<(crate::ast::QualifierFlags, String)>>,
    /// 🔴 `D919`：这枚**函数**名子上一次合上的那一枚声明，返回类型带的那一层顶层 qual（已按档折过）。
    /// 与 `d899_main_quals` 同一个变更点、同一条「合上才挪、冲突不挪」（实测 `Y15` 三枚连写问两句、
    /// 第二句的伴句仍点第一枚 1:11）。
    d919_ret_quals: HashMap<String, Vec<(crate::ast::QualifierFlags, String)>>,
    /// 🔴 `D919` 的「本枚」账：一枚函数 declarator 在 `parse_var_or_func` 里折好的返回 qual，
    /// 按名子记（声明合并排在整条 `parse_decl` 之后，`spec_quals` 那时已被函数体里的声明冲掉 ⇒
    /// 必须在 declarator 那一位就抄下来）。
    d919_written_ret_quals: HashMap<String, crate::ast::QualifierFlags>,
    /// 🔴 `D984`：别名**自己那一层**的顶层 qual（`typedef const int T;` ⇒ `T` 带着 `const`）。
    /// 扁平的 `Type` 交不出标量那一层的顶层 qual ⇒ 与 `locals`/`var_quals` 同一路子另记一本；
    /// 用的时候折回 `spec_quals`，于是对象账、返回账、声明合并与只读那一问读的都是同一层。
    d984_typedef_quals: HashMap<String, crate::ast::QualifierFlags>,
    /// 🔴 `D902`：「这一作用域里这枚 tag 已经定义过」的名册 —— 键是（作用域, 种类, tag 名），
    /// 值是（那一枚 tag 名子的落点, 成员签名）。实测 `G18` 三枚定义连问两句、伴句跟着挪
    /// （第二枚的伴句点第一枚、第三枚的伴句点第二枚）⇒ 与 🟢 `D896` 的「冲突不挪」相反，本册**每次问也每次挪**。
    d902_tag_defs: HashMap<(String, char, String), (Span, String)>,
    /// 🔴 `D922`：本作用域里**被定义过两遍及以上**的具名 struct/union tag。
    /// 键与 🟢 `D902` 同一格（作用域, 种类 's'/'u', tag 名），种类折成字符串只为
    /// 与本户判据的 `named` 拼法共用一枚键；C23 档由判据那道 `is_c23` 门挡住，不进发射。
    d922_redefined_tags: HashSet<(String, String, String)>,
    /// 🔴 `D929`：tag 名在本作用域里**上一枚出现**是哪一种（'s'/'u'/'e'）+ 那名子的落点。
    d929_tag_kind: HashMap<(String, String), char>,
    /// 🔴 `D921` 座位一名册：本作用域里这枚 enum tag 的**上一枚定义** ——（tag 名子落点,
    /// 成员签名（有底层类型那一枚旗 + 逐枚（名, 值）））。实测 `P8`/`X1` 三枚连写问两句、
    /// 伴句跟着挪 ⇒ 每枚定义都挪。
    d921_enum_defs: HashMap<(String, String), (Span, (bool, Vec<(String, i64)>))>,
    /// 🔴 `D921` 座位二名册：本作用域里这枚枚常量的**上一枚出现** ——
    /// （名子落点, 值, 主人 tag 名（空 = 匿名）, 那一枚出现的体号）。
    d921_enum_consts: HashMap<(String, String), (Span, i64, String, u64)>,
    /// 🔴 `D921`：枚举体的号（每进一体递增一格）—— 名册靠它分「同一体内」与「已完成的 enum」。
    d921_body_seq: u64,
    /// 🔴 `D901`：一枚名子**最近一次声明**的存储类（`static`／`extern`）+ 那一枚的作用域。
    /// 实测连问两句那一形（`S15`）⇒ 这张账**每枚声明都挪**，与 🟢 `D896` 主账的「冲突不挪」相反。
    d901_main_static: HashMap<String, Vec<(bool, bool, String, Span)>>,
    /// 🔴 `D899`：这一串声明说明符里由 `typeof(N)` 那一臂**带来**的顶层限定符（不是写下的）。
    /// 实测 `const int v; extern typeof(v) v;` gcc 两句都不交 ⇒ 带来的那一截要进同一张账。
    d899_typeof_quals: crate::ast::QualifierFlags,
    d861_written_unsized: HashSet<String>,
    /// 🔴 `D905`：本枚声明符写下的是 `[0]`（一枚**完整**的 GNU 零长数组），不是空括号 `[]`。
    /// 语法层里两者折出来同形（`ArraySize::Const(0)`）⇒ 🟢 `D861` 那张名册只记 `[]` 的一面，
    /// 相容那一问与拼法两头都少这一枚事实（实测 `int a[3]; int a[0];` 被短路成「合」= 假收 + 落产物）。
    d905_written_zero: HashSet<String>,
    // `D744`：正在解析一枚**已拒**的文件作用域花括号组 ⇒ 里面的嵌套花括号组不再各落一句
    // （gcc 只报最外那一枚，实测 `.work_tmp/st_d744/b/c2.sh` N1/N2/N4）。
    d744_in_refused_braced_group: bool,
    /// `D827`：走到此刻**本 TU 里已有定义**的文件作用域对象名（`extern` 声明不算）。
    /// 实测：`(long)&ext`（只有 `extern int ext;`）与「名字在边界之后才声明」两形 gcc 都**不降档**。
    d827_defined: HashSet<String>,
    /// 🔴 `D845` 的那一枚旗：`parse_params` 的**调用位**是不是「可能带体」的函数 declarator 头。
    /// 只有那一臂要按「体在不在」分岔（🟢 `D838`/🟢 `D842` 那一座自己判）；其余调用位（指针 declarator、
    /// 记录成员位、别枚形参位里的抽象函数类型）都不可能带体 ⇒ gcc 一律只交「声明」那一句。
    d845_func_declarator_head: bool,
    current_function: Option<String>, // 当前函数名 (供 __func__/__builtin_FUNCTION 等使用)
    pub last_variadic: bool,          // parse_params 是否遇到 ...
    decl_storage: StorageClass,       // 最近一次声明说明符中的存储类
    // 🔴 `D958`：本条声明说明符串里有没有写下 `typedef`（typedef 那一形走分支、不进声明符圈 ⇒
    // 圈里那枚 `storage.is_typedef` 读不到它）。逐串清零由 `begin_specifier_run` 管。
    d958_typedef_written: bool,
    decl_attrs: ParsedAttrs, // 类型说明符之间出现的 GNU 属性
    /// 本条声明串首 `[[...]]` 已应用的效果（过账本）。
    ///
    /// `parse_decl` 在 `parse_attributes()` 之后会 `decl_attrs = default()` 清掉
    /// 上一条声明的残值，那一步会把刚解析的 `[[...]]` 一起抹掉（历史实现只手工
    /// 带回 `constexpr`/`nodiscard` 两枚）。这里把 `[[...]]` 的效果单独记一笔，
    /// 清账后整笔补回，`gnu::` 命名空间那一族的映射才不会被重置吃掉。
    /// 每次 `parse_decl` 开头重置，用完 `take()` ⇒ 不会漏到下一条声明。
    std_attr_tail: ParsedAttrs,
    /// 🔴 `D777` 残面（`A12`）：本串说明符里**逐字写过** `_Noreturn` 那一枚拼写。
    /// 空声明那一问要按它把 gcc 的 `error: ‘_Noreturn’ in empty declaration` 交出来 ——
    /// 属性拼法 `__attribute__((noreturn))` 空声明时 gcc 只警告，两枚拼写不许混为一谈。
    d777_noreturn_spec_written: bool,
    decl_auto_type: bool, // __auto_type：类型由初始化表达式推导
    // D688：本条声明的说明符串里，`auto` 是**写在 storage class 那一格**还是**推导那一格**。
    // gcc 的门在 `declspecs_add_scspec` 的 RID_AUTO 臂（方言旗 + 有没有吃过类型说明符），
    // 推导那一格（C23 的 `auto x = 1;`）在文件作用域**合法** ⇒ 不许问这一问。
    d688_auto_written: bool,
    allow_named_type: bool,     // typeof 等上下文允许 Type::Named
    spec_quals: QualifierFlags, // 当前声明说明符中捕获的限定符
    // D668: 「这一串声明说明符里写过 restrict 吗、写在哪一格」的触发处。问句只有一座
    // ([`Self::restrict_specifier_is_pointer`])、一句措辞
    // ([`Self::invalid_use_of_restrict_msg`])、一处读者 (`finish_type`)。
    // 不用新旗而用 `Option<Span>`：`spec_quals` 那一族旗已被 BTF/DWARF 读走
    // (`src/codegen/mod.rs:803`)，本站只问合法性、不动语义载体。`take()` 保证
    // 同一条说明符序列只问一次。
    spec_restrict_span: Option<Span>,
    // D679: 「这一串声明说明符里已经吃过哪一枚 storage class、眼前这一枚与之相容吗」的记账。
    // 一座 ([`Parser::storage_class_combo_step`]，逐枚照 `gcc/c/c-decl.cc` 的
    // `declspecs_add_scspec`)、一处措辞 ([`Parser::storage_class_combo_msg`])、
    // 两位读者（说明符循环**逐枚记账** + 形参位**整串回放**）。一串 = 一条声明 ⇒
    // 开局在 [`Parser::begin_specifier_run`] 清账（成员位不问这一句：实测 `struct S
    // { static static int a; };` gcc 只交 specifier-qualifier-list 那一句，见 `D680`）。
    spec_storage_run: SpecStorageRun,
    /// D693 的一枚记号：本枚声明符里**写下过空括号 `[]`**（柔性数组的写法）。
    /// 语法层的 `Type::Array(_, ArraySize::Const(0))` 同时表示 `[]` 与 GNU 的 `[0]`
    /// 两枚**不同**的东西（实测 `b/c1.sh` 的 B5/B6 那一枚收、A1 那一枚拒）⇒ 这一格只能靠写下的形状记。
    array_suffix_written_unsized: bool,
    /// 🔴 `D1018`：`sizeof`／`_Alignof` 的操作数**不吃值** ⇒ `void *` 那一枚警告那一问不响
    /// （真源 = GCC 把 `complain` 位关掉；实测 `N32` `sizeof *vp`、`N5` `sizeof vp[i]`、
    /// `N33` `_Alignof (vp[i])` 宿主一字不交）。
    d1018_complain: bool,
    /// 🔴 `D1017`：表达式位的 `asm` **只负责吃干净** ⇒ 语义那一问在这一趟不许答
    d1017_mute: bool,
    /// 🔴 `D1017`：这枚 `asm` 站在**语句开头** ⇒ 是 GNU 的 asm 语句，不许问语法错
    d1017_asm_stmt: bool,
    /// 🔴 `D1034`：`__attribute__((transparent_union))` 接在**类型**上的名册 —— 键是字段表那枚
    /// `Arc` 的地址（一枚声明一枚，随类型一路克隆不换键）。实测 `T9`：同成员表的两枚 union 一枚
    /// 有属性一枚没有，宿主按类型分辨 ⇒ 名册不许按成员表内容建。
    d1034_transparent_unions: std::collections::HashSet<usize>,
    /// 🔴 `D1027`：名子 → 逐枚形参「写下的函数类型参数表是 `()`」的旗（与
    /// `d1024_params` 同一格的伴账：枚位对齐）。写手在 `Decl::Func` 的两个登记位
    /// （声明臂 + 定义臂），读手在 `D1024` 的实参座 —— 名字键不随类型克隆漂移
    /// （`lookup_ident_type` 的 `resolve_type_latest_deep` 每次重建 `TyBox`，
    /// `Arc` 地址键在表达式类型面必然丢失，D1034 的键法在这里行不通）。
    d1027_decl_unproto: HashMap<String, Vec<bool>>,
    /// 🔴 `D1027`：本枚（正在问声明合并的这枚 `Decl::Func`）写下的逐枚 `()` 旗。
    /// `d896_ask_conflicting` 读它当 new 侧的旗（账上那本是 prev 的）。
    d1027_new_unproto: Vec<bool>,
    /// 🔴 `D1027` 的「本枚」旗：类型成形点（抽象函数指针/嵌套函数指针 declarator）在
    /// `parse_type` 归途把它置位，`parse_params_inner_body` 推 `Param` 时取走
    /// （`std::mem::take`，下一枚形参从 false 起跑）。类型层不带 `()` 与 `(void)`
    /// 的区分位，旗只能走这一条侧道。
    d1027_last_unproto: bool,

    /// 🔴 `D869`：本枚声明符**逐圈**记下「这一圈的 `[` 之后紧跟 `]`」（按写下的顺序压，折叠那一步取走）。
    /// 🟢 `D693`/🟢 `D861` 在册的那道坎是「`[]` 与 GNU 的 `[0]` 在语法层同形（`ArraySize::Const(0)`）」，
    /// 而「多维只有首维允许空着」那一问要的是**哪一圈**写下的空括号：`int a[][3]` 宿主收、
    /// `int a[3][]` 宿主拒、`extern int arr[3][0]` 宿主又收 ⇒ 🟢 `D861` 那个**逐声明符**的 bool 在这一问里
    /// 三个形状都读成同一枚 ⇒ 只能逐圈记。写者两处（`d861_written_unsized_size` 真、`fold_array_dim` 假），
    /// 读者是折叠那一步。
    d869_dim_written: Vec<bool>,
    /// 🔴 `D869`：说明符那一枚 typedef 自己是不是**写下的 `[]`**（`typedef int T[]; T t[3];` 宿主问、
    /// `typedef int Z[0]; Z z[3];` 宿主不问）。在说明符解析读 typedef 那一臂推前、折叠取走即清。
    d869_spec_written_unsized: bool,
    /// 🔴 `D869`：折叠那一步照出的「元素写下成 `[]` 的那一圈」**拼出来的元素名**（`int[]`）。
    /// 主句与伴句都要落在 declarator 的名字位上，而折叠处（尤其 `parse_array_suffix` 那一支）
    /// 手上没有名字 ⇒ 判据先在折叠座记这一格，名字/落点由读者那一枚 `d869_flush_ask` 补。
    /// 每枚声明符最多一句（宿主答过就把元素换成 `error_mark_node`）⇒ 一枚 Option 足够，
    /// 开局在 [`Parser::begin_specifier_run`] 清账（读不到的那一形不许递给下一条声明）。
    d869_pending: Option<(String, bool)>,
    /// 🔴 `D1009`：现在这枚后缀圈在不在**函数原型作用域**里（宿主 `c-decl.cc:5338` 那一问的
    /// `current_scope->parm_flag`）。宿主只在 `push_parm_scope` / `pop_scope` 那一进一出改这一格 ⇒
    /// 本站照同一形状记成一枚**深度计数**：`parse_params_inner` 进一处加、出一处减（嵌套的函数指针
    /// 形参表也算原型作用域，实测 `void f(int (*)[*]);` 宿主零句）。
    d1009_parm_scope: usize,
    /// 🔴 `D1009`：本条声明里**写下过 `[*]`**（宿主 `c-decl.cc:5351` 的 `current_scope->had_vla_unspec`）。
    /// 原型那一族答过之后只把这格记下来；**带体的函数定义**才交那一句（宿主 `c-decl.cc:8445`
    /// `if (funcdef_flag && arg_info->had_vla_unspec) error (...)`，句子没有 loc ⇒ 落**声明起点**）。
    d1009_had_star_dim: bool,
    /// 🔴 `D1009`：本条声明的**起点**（宿主那一句落 `input_location` ⇒ 实测四形都在 1:1）。
    /// 开局在 [`Parser::begin_specifier_run`] 抄（与 `d1009_had_star_dim` 同一把清账）。
    d1009_decl_start: Span,
    /// D691 的一枚记号：本条声明的类型里**写下过 `_Atomic` 的限定拼写**（两种次序都算）。
    /// 语法层不建模它（`Type` 里那一格没有归宿：`_Atomic(type)` 那一形才有 `Type::Atomic` 包装）
    /// ⇒ 而 gcc 在那里问的正是 `type_quals & TYPE_QUAL_ATOMIC`（实测 `b/c1.sh` 的 A1 交
    /// `bit-field ‘a’ has atomic type`）⇒ 只能靠写下的拼记下来。
    /// **两位写者**（`D702`）：说明符循环的 `KwAtomic` 那一臂管前缀那一形（`_Atomic int a`）、
    /// `parse_ptr_suffix` 管写在 base 类型之后那一形（`int _Atomic a`）—— 后者只在
    /// 「这一枚限定符后面不跟 `*`」时写，因为跟 `*` 时那一位属于**所指**而不是字段自己
    ///（实测 `int _Atomic *p : 3;` gcc 只交 `bit-field ‘p’ has invalid type`）。
    /// 读走即清（同一条声明的逗号声明符共用一次，下一条不许继承）。
    atomic_spec_written: bool,
    /// D694 的一枚记号：本枚**声明符**折成了「函数那一层」（`struct T { void f (void); };`），
    /// 存的是（字段名，名字的 span）。句子不在声明符圈交 —— gcc 的那一问排在
    /// `check_bitfield_type_and_width` 之后，位域那一形要先让类型族那一问答过。
    field_fn_declarator: Option<(String, Span)>,
    /// D694 的另一枚记号：本枚**声明符**读到的名字那一枚的 span（`int *a;` 的落点是 `a`，
    /// 不是 `*`）。`D711` 的那一句按 gcc 同位点它；没有名字那一形（匿名）留 `None`。
    field_name_span: Option<Span>,
    /// D711 的一枚记号：刚读完的那一枚**类体**的名册（已问过一遍、撞名的那几枚名字已抹掉）。
    /// 只有「匿名 + 无 tag」的那一枚成员会把它取走并进自己的账（同 gcc 的
    /// `detect_field_duplicates_hash` 递归 `TYPE_FIELDS`）；每枚成员声明开头清一次，不许继承。
    member_names_slot: Option<Vec<MemberNames>>,
    /// D692 的一本账：文件作用域那几枚「类型折不出大小」的对象（不完整 struct/union/enum）。
    /// gcc 把它们推到本枚 TU 末尾才问（`incomplete_record_decls`），所以**后面补得上 tag
    /// 就当没问**（实测 `b/c1.sh` 的 R1..R5 五形两侧同收）⇒ 这里存的是**类型本身**，
    /// 末尾那一趟先按登记表回填再问一次。
    d692_storage_pending: Vec<(String, Span, Type)>,
    /// D712 的一本账：文件作用域 `void` 对象（gcc 豁免那一臂）攒下的「大小不知」那几句。
    /// 一枚名只一笔，落点取**最后一枚**暂定定义（实测 `b/c1.sh` 的 R1/R2：`void v; void v;`
    /// 一句、指第二枚的名字），交句序按**第一枚**出现的序；`program` 末尾没别的错才交。
    d712_storage_pending: Vec<(String, Span)>,
    /// `D719` 的一本账：文件作用域写了 `register` 又没绑寄存器名的那几枚对象。
    /// gcc 的那一句住在**输出期**（[`gcc/varasm.cc:1515`](file:///root/gcc-15.3.0/gcc/varasm.cc#L1515)）
    /// ⇒ 排在**所有**解析期的句子之后，包括 `D692`/`D712` 那两本挂在 TU 末尾的账
    ///（实测 `struct S; register struct S x;` 先 `storage size of ‘x’` 后 `register name…`）。
    d719_register_pending: Vec<(String, Span)>,
    /// 🔴 `D817` 的一本账：块作用域里以 `auto` 贴函数 declarator **声明**了、到本层作用域关闭
    /// 仍没给定义的那几枚名子（`(名字, 标识符那一格的落点, 声明时那一层的块深)`）。
    /// gcc 的那一句住在 `finish_scope` ⇒ 发射位是**本层块关闭之前**，不是声明位。
    d817_nested_pending: Vec<(String, Span, usize)>,
    /// 🔴 `D817`：当前打开的块层数（`parse_block` 一进一出各加减一枚）。
    d817_block_depth: usize,
    /// `D718`：本串说明符里那一枚**推导位** token（`None` ⇒ 这一串没走推导位）。
    /// 与 `d688_auto_written` 同桌、同一串清一次，但读的是**另一格**：那一枚问的是
    /// 「文件作用域写了 storage class」，这一枚问的是「推导位没吃到初值 / 声明符不是光名字 / 还跟了逗号」。
    d718_deduced: Option<DeducedAutoKind>,
    /// D712 的一枚记号：本条声明的**起点**（那一枚说明符的第一枚 token）。gcc 的带初值那一句
    /// 按声明起点落点（实测 `void vi = 0;` ⇒ `1:1`），而「大小不知」那一句按名字落点。
    specifier_run_sp: Option<Span>,
    decl_quals: QualifierFlags, // 声明符中捕获的限定符 (如 * const 中的 const)
    spec_addr_space: AddrSpace, // 当前声明说明符中捕获的地址空间

    /// 当前声明符累积到的「在指针链里撞到的属性」。
    ///
    /// `skip_ptr_qualifiers` 早期直接 `skip_attributes()` 丢弃它们，于是
    /// `int *__weak f(void)` 里的 weak 永远到不了 FuncDecl：符号发成 GLOBAL
    /// 而不是 WEAK（gcc 是 WEAK）。内核用大量这种写法的弱桩，与架构侧的强定义
    /// 同名，`ld -r vmlinux.o` 因此报 multiple definition。声明符入口清零、出口合并。
    declarator_attrs: ParsedAttrs,
    opts: ParseOptions,
    shadow_counter: i32, // 嵌套块遮蔽重命名计数器
    /// 语句表达式解析深度 (>0 时块内局部一律取唯一名)。
    /// 同一表达式里的几个 `({...})` 是**兄弟**作用域，不构成词法遮蔽，
    /// 但它们的值可能同时活着（`({..}) + ({..})`）；后端 var_map 按名唯一，
    /// 同名局部因此共用一帧槽，后一个覆写前一个。
    force_unique_locals: u32,
    parse_depth: u32,            // 递归深度计数器 (防止栈溢出)
    paren_decl_ty: Option<Type>, // 括号化声明符的类型 (如 int *(p[25]))
    // 🔴 `D1007`：`(name(params)` 那一臂留下**未闭合的组**那一枚 `(` ⇒ 参数表交回后由它决定
    // 眼前那枚 `)` 属不属于 declarator（属 ⇒ 收下，后面就能看见 `{`）。
    d1007_group_paren: bool,
    in_switch_depth: u32, // switch 嵌套深度 (>0 表示在 switch 体内)
    // 循环嵌套深度 (>0 表示在 while/do/for 体内)。`break` 在 switch 里合法、`continue`
    // 只认循环，所以两枚语句各看一个深度：break = loop+switch，continue = loop。
    in_loop_depth: u32,
    // 本条声明开始时的 error 计数。赋值的 `ic_assign`/`ic_init` 判据据此让位：
    // 说明符或声明符自己已经报过错（如 `typeof(int *) __auto_type x = 1;` 的
    // «two or more data types»）时，宿主 gcc 不再叠类别转换那一句。
    d1005_decl_err_mark: usize,
    block_ended_with_case: bool, // parse_block 是否因 case/default 而终止
    pending_close_brace: u32,    // 未消费的内层 '}' 计数 (Duff's device)
    // 仍打开的 Duff's device 内层块的遮蔽改名映射栈 (与 pending_close_brace
    // 对应的 scope 配对)。parse_block 因 case/default 提前终止时把本块的
    // shadow_map 移入此处, 使其对 parse_cases 随后收集的、词法上仍在同一块内
    // case 体及块内共享 label (如 next_tail) 继续生效, 直到匹配的 '}' 被消费。
    duff_shadow_stack: Vec<Vec<(String, String)>>,
    /// 🔴 `D880` 站「元素那一问已经由退化位答过」的形参名册（键 = 形参起点）。实测 gcc **一枚声明符只问
    /// 一句**元素句（`struct S a[2][3]` 也只一句，`.work_tmp/st_d880/probe_gnu23.log` `H5`），而本站两位
    /// 读者会各问一句：退化位管最外层数组，本站管藏在指针后面的那一层（`struct S (*p)[2]` ⇒ `G30`/`H21`/
    /// `H30` 只有本站答得到，腿 L1/L4 分别摘两侧量的就是这个分工）。多维形参两侧都答得到 ⇒ 靠这枚名册
    /// 让本站让位。
    d885_element_asked: Vec<(u32, u32)>,
    /// 🔴 `D879`：指定位那一问已经答过的**名子**位点（同一枚名子只一句：对象声明那一臂与复合字面量
    /// 那一臂会走到同一枚 `InitList` 上，实测 `struct S s = (struct S){ .b = 1 };` 两侧各自读得到）。
    d879_asked: Vec<(u32, u32)>,
    /// 🔴 `D867`：初值列里是否出现了柔性数组成员这一项（`d879_walk` 顺手标，
    /// 由 `d879_check_decl` 按对象存储期决定是否发 `U8`）。
    d867_fam: Option<Span>,
    /// 真正以 `[]` 写下的柔性数组字段名。`[0]` 是 GNU 零长数组，gcc 允许在
    /// 自动存储期初始化；只有 `[]` 那一族才触发 `-Wimplicit-int` 风格的 U8。
    d867_true_fam_fields: HashSet<String>,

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

/// 🔴 `D851`：编译器自带的那一族调用名（**唯一真源**）。两个读者共用这一张表：
///   * `note_implicit_function_call` 用它答「这一枚名字不是隐式声明进来的函数」；
///   * `ir::d851_callee_needs_sentence` 用它答「这一枚 callee 不许问 `called object …` 那一句」。
/// 实测宿主 gcc 15.3.0 收下这四族（`__sync_synchronize();`、`__atomic_load_n(&v, 1);`、
/// `__builtin_abs(-1)`、`__compiletime_assert_…` 都 `rc=0` 落产物），而本站把它们的 callee 记成
/// `Local(名字)` 且类型不是 `Function`（codegen 按名字特殊分派）⇒ 各写一份前缀迟早分岔，这里只留一份。
pub fn is_intrinsic_callee(name: &str) -> bool {
    [
        "__builtin_",
        "__atomic_",
        "__sync_",
        "__compiletime_assert_",
    ]
    .iter()
    .any(|p| name.starts_with(p))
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
