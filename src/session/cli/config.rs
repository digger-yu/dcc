// src/cli.rs - 命令行参数解析
// CLI 只是"配置 + 文件列表"的扁平化,不做任何决策。
// 真正的决策 (启不启优化、目标平台) 在 driver 层。
//
// 我们只支持最常用的 GCC 子集选项,够用即可。

use crate::link::BuildIdStyle;
use crate::sanitizer::SanitizerFlags;
use std::io::Write as _;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputLang {
    C,
    Cpp,
    Assembler,
    AssemblerWithCpp,
}

/// ftrace instrumentation mode
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FtraceMode {
    #[default]
    None,
    /// -pg: call mcount after prologue
    MCount,
    /// -mfentry: call __fentry__ before prologue
    FEntry,
    /// -mrecord-mcount: call __fentry__ + record in __mcount_loc
    RecordMCount,
}

/// Stack protector guard register
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StackGuardReg {
    #[default]
    Fs, // default: %fs:0x28
    Gs, // per-CPU: %gs:0x28
}

/// 内联汇编不可编码时的处理策略 (`--asm-fallback=`)。
///
/// 定义在 cli 而非 codegen: 它是一个用户选项的语义, 且 `EmitOptions` 已经
/// 依赖 `cli::Arch` —— 把策略类型放在下层会反向依赖上层。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AsmFallback {
    /// 每个不可编码行报 E0311 硬错误 (默认, 保持历史行为向后兼容)
    #[default]
    Error,
    /// 整个 TU 降级为 GAS 文本, 交 `as` 汇编
    Gas,
}

impl AsmFallback {
    /// 只接受 `gas` / `error`: 未知值必须报错, 绝不能静默当成默认值。
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "error" => Ok(AsmFallback::Error),
            "gas" => Ok(AsmFallback::Gas),
            other => {
                Err(format!("unknown --asm-fallback value '{other}' (expected 'gas' or 'error')"))
            },
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            AsmFallback::Error => "error",
            AsmFallback::Gas => "gas",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub inputs: Vec<PathBuf>,
    pub output: PathBuf,       // 默认 a.out
    pub output_explicit: bool, // -o 是否由用户显式指定
    pub opt: u8,               // 0..3
    pub size_opt: bool,        // -Os: 尺寸优化模式
    pub std: StdMode,
    pub target: TargetTriple,
    pub freestanding: bool,
    /// `-static`：静态链接。宿主 `ld` 直驱路径下不写 PT_INTERP、用 `libc.a`
    /// 而不是 `libc.so`；host cc 退路原样透传。内置链接器的 `Executable`
    /// 本来就是静态 ET_EXEC，本旗标在那里无额外语义。
    pub link_static: bool,
    /// `-static-libstdc++`：链接 C++ 产物时需要 libstdc++ 运行时。
    ///
    /// 纯 `.o` 链接（`dcc -o prog a.o b.o`）没有扩展名可判语言, 而
    /// `_Unwind_Resume` / `__gxx_personality_v0` / `__cxa_pure_virtual` 必须先有
    /// libstdc++ 才能解析 —— GCC 的 builder 链接一律带这一枚, 它是唯一可靠信号。
    pub static_libstdcxx: bool,
    pub include_paths: Vec<PathBuf>,
    pub system_paths: Vec<PathBuf>,
    /// -iquote 搜索路径: 仅用于 "..." 引号包含
    pub quote_paths: Vec<PathBuf>,
    /// -idirafter 搜索路径: 在所有其他路径之后搜索
    pub after_paths: Vec<PathBuf>,
    pub defines: Vec<(String, Option<String>)>, // -D NAME=VALUE
    pub dump_ast: bool,
    pub verbose: bool,
    pub relocatable: bool, // -c / -r
    pub link_mode: bool,   // -r 合并 .o（依赖 host ld/objcopy，非内置链接器）
    pub emit_asm: bool,    // -S: 输出汇编文本 .s
    /// --asm-fallback=gas|error: 内联汇编编不出时是报错还是整 TU 降级为 GAS 文本
    pub asm_fallback: AsmFallback,
    pub preprocess_only: bool, // -E: 只做预处理
    pub dump_macros: bool,     // -dM: 预处理后输出所有宏定义
    /// `-P`: 不在预处理/汇编文本输出里发 `# N "file"` 行标记（GCC 同义）。
    pub no_linemarkers: bool,
    /// `-fpreprocessed`: 输入已经过一次预处理（ccache/distcc 直传 `.i`）。
    pub preprocessed_input: bool,
    pub force_includes: Vec<String>, // -include file: 强制包含文件
    pub pch_opts: crate::preproc::PchOptions, // PCH (预编译头): -fpch-include / -fpch-create
    pub syntax_only: bool,           // -fsyntax-only: 只做语法检查, 不生成代码
    pub emit_module_file: Option<PathBuf>, // --emit-module-file=foo.bmf: 输出模块接口 (BMF)
    pub dep_file: Option<PathBuf>,   // -MF: 依赖文件输出路径
    pub dep_target: Option<String>,  // -MT/-MQ: 依赖文件中的目标名
    pub gen_dep: bool,               // -M/-MM/-MD/-MMD: 是否生成依赖文件
    pub dep_mmd_only: bool,          // -MM/-MMD: 排除系统头文件
    pub dep_phony: bool,             // -MP: 为每个头文件生成 phony 目标
    pub dep_no_compile: bool,        // -M/-MM: 仅生成依赖, 不编译
    pub dep_quote_target: bool,      // -MQ: 对目标中的 $ 转义
    pub red_zone: bool,
    pub frame_pointer: bool,
    pub sse: bool,
    pub kernel_code_model: bool,
    pub auto_var_init_zero: bool, // -ftrivial-auto-var-init=zero
    /// `-ffp-int-builtin-inexact`（GCC 默认开）/ `-fno-fp-int-builtin-inexact`：
    /// ceil/floor/round/trunc 内建是否允许因舍入而置 FE_INEXACT。C23 F.10.6.1 起
    /// 要求这四个内建精确，GCC 用这个开关切换；默认仍允许不精确以兼容旧代码。
    /// dcc 侧落地为 roundsd/roundss 的 imm8[2]（SPE：抑制精度异常）。
    pub fp_int_builtin_inexact: bool,
    pub stack_protector: bool, // -fstack-protector / -fstack-protector-all / -fstack-protector-strong
    /// `-fstack-protector-strong`：插桩范围按 GCC 的 strong 判据**逐函数**判定
    /// （数组局部 / 局部地址被取 / VLA），而不是把每个函数都插桩。
    /// 内核早启动路径（`native_write_cr4()` 在 GS 基址建立前执行）依赖这一点：
    /// 它只有标量局部，GCC 不插 canary，dcc 若无条件插就会在 `%gs:0x28` 上 #PF。
    pub stack_protector_strong: bool,
    pub unwind_tables: bool, // -fno-asynchronous-unwind-tables / -fno-unwind-tables
    pub function_return_thunk_extern: bool,
    pub indirect_branch_thunk_extern: bool,
    pub patchable_function_entry: Option<(usize, usize)>,
    /// `-fcf-protection=branch|full`：函数入口发 `endbr64`。
    ///
    /// 内核 `arch/x86/Makefile:102` 用 `cc-option` 探测它就往下传，产物里 gcc 会在
    /// 每个函数入口写 `F3 0F 1E FA`（实测 `arch/x86/mm/fault.o` 有 2 处）。dcc 以前
    /// 「接受但忽略」，于是 C 代码里 endbr64 计数为 0 —— objtool `--ibt` 只 WARN 不挡
    /// 构建，所以这个缺口一直没露出来，但它在 IBT 硬件上是 `#CP`。
    pub cf_protection: bool,
    pub debug_level: u8, // 0=off (g0), 1=g1, 2=g2, 3=g3
    /// `-gmlt` / `-gline-tables-only`：只发行号表，不发类型/变量 DIE。
    /// 与 `debug_level` 正交：等级决定「发不发、发多少行号与 CFI」，
    /// 本位决定「要不要展开类型图」。
    pub debug_line_tables_only: bool,
    pub dwarf_version: u8, // DWARF version: 4 or 5 (default 4)
    pub lto_enabled: bool,
    /// 是否把 DBC 位码写进 `.dcc.lto` 节。仅 `-r`（可重定位合并）为真：
    /// 最终链接不消费它，`-c` 产物带位码只是让每个 `.o` 大出 2–3 倍。
    pub emit_lto_bitcode: bool,
    pub function_sections: bool, // -ffunction-sections（-flto 时默认开启）
    pub data_sections: bool,     // -fdata-sections (每个变量独立 section)
    pub gc_sections: bool,       // -Wl,--gc-sections (链接时垃圾回收未用 section)
    pub specs: Option<String>,   // -specs=nano.specs (Newlib-nano 规格文件)
    pub output_format: crate::output_format::OutputFormat, // --output-format=binary/hex
    pub sanitizers: SanitizerFlags,
    pub input_lang: InputLang,
    pub as_options: Vec<String>, // -Wa, 传递给汇编器的选项
    pub m32: bool,               // -m32: 32 位目标, 汇编输入传 --32 给 as；C 输入硬错 E0319
    /// `-m16`: 16 位实模式代码。汇编输入走 `as --32`（GAS 没有 `-m16`，16 位由源
    /// 文件里的 `.code16`/`.code16gcc` 承担）；C 输入由 `codegen::x86_16` 后端发射
    /// i386 机器模型 + `.code16gcc` 指令流的 ELF32/EM_386 对象（起）。
    pub m16: bool,
    /// `-mregparm=N`（0..=3）。`-m16` 默认 3；真实 ABI 的寄存器传递由 x86-16 后端
    /// 实现，这里只负责解析/存储（与 GCC 同口径，越界值报错）。
    pub mregparm: Option<u8>,
    /// 单 TU 内多线程发码。**默认关**（`DCC_PARALLEL=1` 显式开启，`DCC_NO_PARALLEL=1`
    /// 否决），理由与实测读数见 [`parallel_codegen_requested`]。
    pub parallel_codegen: bool,
    pub jobs: Option<usize>, // -j<N>: 多文件并行编译线程数 (None=auto)
    pub permissive: bool,    // -fpermissive：未知 typedef 降级为 int
    pub gnu89_inline: bool,
    pub cxx_native_mode: crate::cpp::feature_matrix::CxxNativeMode,
    pub raw_args: Vec<String>, // 原始参数（sanitizer/LTO 探测）

    // 内置链接器相关（-pie / -shared / -flinker-output=）
    pub built_link: bool, // 走 src/link/ 全内置链接器而非 host ld -r
    pub output_kind: LinkerOutputKind, // Executable / PIE / Shared
    pub soname: Option<String>,
    pub linker_entry: Option<String>, // -e: 显式指定 entry
    pub linker_lto: bool,             // 启用 IR 级 LTO
    /// --exclude-libs: 隐藏静态库符号 (all / libfoo,libbar)
    pub exclude_libs: Vec<String>,
    /// --build-id: build-id 风格
    pub build_id: BuildIdStyle,
    /// --no-undefined-version
    pub no_undefined_version: bool,
    /// 链接器扩展选项 (-z, -rpath, -fuse-ld= 等)
    pub link_opts: crate::link::link_opts::LinkOpts,
    /// 链接库名 (-lxxx)
    pub link_libs: Vec<String>,
    /// --whole-archive 强制提取所有成员的静态库名
    pub whole_archive_libs: Vec<String>,
    /// 位于 `--whole-archive` 区间内的**显式输入文件**（`.a` 路径）。
    ///
    /// `whole_archive_libs` 只能表达 `-lfoo` 形式；`ld --whole-archive libx.a`
    /// 是按**位置**生效的，所以显式归档必须单独记下来，否则 host 链接路径把
    /// flag 透传到所有对象之后，语义就丢了（未被引用的成员仍被丢弃）。
    pub whole_archive_inputs: Vec<PathBuf>,
    /// 库搜索路径 (-L)
    pub lib_search_paths: Vec<PathBuf>,
    /// 未被内置链接器建模的 `-Wl,...` 原始选项，host-cc 链接时原样透传。
    ///
    /// 典型是 `-Wl,-E` / `-Wl,--export-dynamic`：Lua 的 `ltests` 套件要求主程序
    /// 导出 `lua_*` 符号供 `libs/*.so` 解析，否则 `require` 时报
    /// `undefined symbol: lua_gettop`。旧实现把这类参数静默丢弃。
    pub host_link_args: Vec<String>,
    /// gc-sections 显式根符号 (-u)
    pub gc_sections_root: Vec<String>,
    /// -fno-semantic-interposition
    pub no_semantic_interposition: bool,
    /// -fsemantic-interposition
    pub semantic_interposition: bool,
    /// -fuse-ld=<name>
    pub fuse_ld: Option<String>,
    /// --gdb-index
    pub gdb_index: bool,
    /// --compress-debug-sections=<style>
    pub compress_debug: Option<String>,
    /// -flto-partition=N
    pub lto_partitions: Option<u32>,
    /// -ftrapv: 有符号整型溢出时调用 abort
    pub trapv: bool,
    /// -fbounds-check / -fsanitize=bounds: 数组下标运行时边界检查
    pub bounds_check: bool,
    /// -Wint-conversion: 隐式整数↔指针转换警告
    pub warn_int_conversion: bool,
    /// -Wno-incompatible-pointer-types: 关闭指针↔指针那一族的类别转换诊断
    /// （GCC 14+ 默认 permerror，内核构建用这个旗标关掉）
    pub warn_incompatible_ptr_types: bool,
    /// -Wint-truncation: 整数截断警告
    pub warn_int_truncation: bool,
    /// -Wimplicit-declaration: 未声明标识符警告
    pub warn_implicit_decl: bool,
    /// -Wimplicit-int: 隐式 int（`x;` / `foo(void){…}`）那一句是否发射。
    /// 与 `warn_implicit_decl` 同族：默认 true（C99+ 按 GCC 14+ 口径交 error），
    /// `-Wno-implicit-int` 关成零句。
    pub warn_implicit_int: bool,
    /// -Wimplicit-fallthrough: switch case 隐式贯穿警告
    pub warn_implicit_fallthrough: bool,
    /// `-Wreturn-mismatch` / `-Wno-return-mismatch`: return 与函数返回类型
    /// 不匹配的诊断是否发射 (GCC 默认开启)。
    pub warn_return_mismatch: bool,
    /// -Wundef: #if 中未定义标识符警告
    pub warn_undef: bool,
    /// -undef: 不预定义系统/编译器特有关宏（`__GNUC__`/`__x86_64__` 等），
    /// C 标准要求的 `__STDC*` 保留，与 gcc `-undef` 同口径。
    pub undef_builtins: bool,
    /// PGO / GCOV / AutoFDO / LBR / MemProf / Offloading 统一配置
    pub profile: crate::profile::ProfileConfig,
    /// IPA-SRA 配置: -fipa-sra
    pub ipa_sra: crate::ipa_sra::IpaSraConfig,
    /// -fdiagnostics-color=always|never|auto
    pub diag_color: crate::diagnostics::ColorPolicy,
    /// -fdiagnostics-format=github|clang|msvc|vi|sarif
    pub diag_format: crate::diagnostics::FormatStyle,
    /// -fdiagnostics-show-template-tree
    pub diag_show_template_tree: bool,
    /// --bootstrap-compare=<ref.o>: 自举回归对比. 编译结束后, 把当前输出
    /// 与 ref.o 做三层对比 (byte / struct / semantic), 仅做诊断打印, 不阻塞.
    pub bootstrap_compare: Option<PathBuf>,
    /// --sysroot=<path>: 根目录, 头文件查找与链接器 -L 均带 <path>/include,
    /// <path>/lib 前缀. 为 musl 交叉编译提供完整 sysroot 路径.
    pub sysroot: Option<PathBuf>,
    /// --vdso=<path>: vDSO ELF 文件路径, 嵌入输出 layout 的 .text.vdso 节
    pub vdso: Option<PathBuf>,
    /// -T <script>: 链接器脚本路径
    pub linker_script: Option<PathBuf>,
    /// ftrace 插桩模式 (-pg/-mfentry)
    pub ftrace_mode: FtraceMode,
    /// `-mrecord-mcount`：独立于插桩模式的「记 `__mcount_loc`」开关
    pub record_mcount: bool,
    /// -finstrument-functions: 函数入口/出口插桩
    pub instrument_functions: bool,
    /// 栈保护 guard 寄存器 (-mstack-protector-guard-reg=)
    pub stack_protector_guard_reg: StackGuardReg,
    /// `-mstack-protector-guard-symbol=<sym>`：canary 符号名。
    ///
    /// 内核 x86_64 传的就是 `-mstack-protector-guard-symbol=__ref_stack_chk_guard`
    /// （arch/x86/Makefile 在 CONFIG_STACKPROTECTOR + SMP 下无条件追加），GCC 因此发
    /// `%gs:sym(%rip)` 而不是 `%gs:0x28`；后者要 GS 基址已指向 per-cpu 区，而早启动
    /// 路径（`native_write_cr4()`）在 GS 基址为 0 时就执行了。
    pub stack_protector_guard_symbol: Option<String>,
    /// -fstack-clash-protection: 大块栈分配逐页探测
    pub stack_clash_protection: bool,
    /// 严格别名假设；用于标量记录字段的存储转发（默认 true）。
    pub strict_aliasing: bool,
    /// -fno-strict-overflow: 关闭有符号溢出优化假设 (默认 true)
    pub strict_overflow: bool,
    /// -fpic/-fPIC: 位置无关代码模式。x86_64 通过 GOT 取得可抢占符号的地址。
    ///
    /// 另一个消费者是稠密 switch 的跳表降级（`ssa::structure`）：表项是
    /// `.quad 标号` 的**绝对** 64 位地址，在 PIC 产物里会发成 R_X86_64_64 ——
    /// EFI stub 明确禁止绝对重定位（`libstub/Makefile` 的 STUBCPY 检查会在
    /// vsprintf.o 上报错），而且 PIC 的本意就是「不绑定地址」。此模式下退回
    /// 比较链分派（低效但正确）；非 PIC（内核主体 `-fno-PIE`）行为不变。
    pub pic: bool,
    /// -fshort-wchar: wchar_t 2 字节模式
    pub short_wchar: bool,
    /// -fno-common: 公共符号处理
    pub no_common: bool,
    /// -fcached: 增量编译 (基于源文件哈希跳过未变更文件的编译)
    pub incremental: bool,
    /// CPU 特性显式覆盖 (-mavx / -mno-avx 等)
    pub cpu_feature_overrides: crate::cpuid::CpuFeatureOverrides,
    /// CLI 解析期间收集的警告 (未知/忽略的标志等)
    pub cli_warnings: Vec<String>,
    /// -ffile-prefix-map=OLD=NEW: DWARF 调试信息路径重映射
    pub file_prefix_maps: Vec<(String, String)>,
    /// -fmacro-prefix-map=OLD=NEW: __FILE__ 宏展开路径重映射
    pub macro_prefix_maps: Vec<(String, String)>,
    /// -fmacro-backtrace-limit=N: 宏展开递归深度上限 (默认 128)
    pub macro_backtrace_limit: usize,
    /// -trigraphs: 启用 C89 trigraph 替换 (??= ??( ??/ ??) ??' ??< ??! ??> ??-)
    pub trigraphs: bool,
    /// -march=<name>: 目标架构微架构 (x86-64-v2/v3/v4/native 等)
    pub march: Option<String>,
    /// -mtune=<name>: 调度优化目标微架构
    pub mtune: Option<String>,
    /// -mcpu=<name>: ARM 等价于 -march + -mtune
    pub mcpu: Option<String>,
    /// -mthumb/-marm: ARM 指令集模式 (默认 Arm)
    pub arm_instruction_mode: ArmInstructionMode,
    /// -mfloat-abi=: ARM/RISC-V 浮点 ABI 模式 (默认 Soft)
    pub float_abi: FloatAbi,
    /// -ffast-math: 激进浮点优化 (允许重结合/倒数/非IEEE)
    pub fast_math: bool,
    /// -ffp-contract=: FP 收缩模式
    pub fp_contract_mode: FpContractMode,
    /// -falign-loops=N: 循环头部对齐边界 (2 的幂, 0=不对齐)
    pub align_loops: u32,
    /// -falign-jumps=N: 跳转目标对齐边界 (2 的幂, 0=不对齐)
    pub align_jumps: u32,
    /// -falign-functions=N: 函数入口对齐边界 (2 的幂, 0=由后端自己定)
    ///
    /// 内核 `Makefile` 在 `CONFIG_FUNCTION_ALIGNMENT=y` 时传 `-falign-functions=16`，
    /// gcc 会为每个函数发一条 `.p2align 4`：函数入口按 16 对齐，而且**自定义代码节**
    /// (`.noinstr.text` / `.init.text` / `.entry.text`) 的 `sh_addralign` 就是由这条
    /// `.p2align` 抬到 16 的 (GAS 对不认识的节名默认给 1)。不支持本选项时那些节只会
    /// 拿到默认对齐，与 gcc 产物不同。
    pub align_functions: u32,
    /// --profile-parse / -fprofile-parse: 输出预处理/词法/解析阶段的 JSON 性能数据
    pub profile_parse: bool,
}

/// -ffp-contract= 模式: FP 收缩 (fma) 策略
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FpContractMode {
    /// -ffp-contract=fast: 允许任意 FP 收缩
    Fast,
    /// -ffp-contract=on: 仅收缩源码中显式表达的 FMA
    On,
    /// -ffp-contract=off: 禁止 FP 收缩
    Off,
    /// 默认: 与 on 相同 (C 标准)
    #[default]
    Default,
}

/// ARM 指令集模式 (-mthumb/-marm)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ArmInstructionMode {
    /// -marm: 32-bit ARM 指令集 (默认)
    #[default]
    Arm,
    /// -mthumb: 16/32-bit Thumb-2 指令集
    Thumb,
}

/// 浮点 ABI 模式 (-mfloat-abi=)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FloatAbi {
    /// -mfloat-abi=soft: 纯软件浮点 (默认)
    /// 浮点参数通过整数寄存器传递
    #[default]
    Soft,
    /// -mfloat-abi=softfp: 软件浮点 ABI, 硬件浮点指令
    /// 浮点参数通过整数寄存器传递, 但使用硬件 FPU
    SoftFp,
    /// -mfloat-abi=hard: 硬件浮点 ABI
    /// 浮点参数通过浮点寄存器传递
    Hard,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(clippy::upper_case_acronyms)]
pub enum LinkerOutputKind {
    #[default]
    Executable, // 默认
    PIE,    // -pie
    Shared, // -shared
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StdMode {
    C89,
    C99,
    C11,
    C17,
    C23,
    Gnu89,
    Gnu99,
    Gnu11,
    Gnu17,
    Gnu23, // GNU 扩展
    /// C2Y 草案（N3xxx）。与 C23 同语法基线 + 已落地的草案特性；
    /// 独立成档而不是折成 C23：`__STDC_VERSION__`、`as_str()` 与将来
    /// 「C2Y 才有的语法」都要能单独问。
    C2Y,
    /// GNU C2Y（GNU 扩展 + C2Y）。
    GnuC2Y,
    Cpp11,
    Cpp14,
    Cpp17,
    Cpp20,
    Cpp23,
    GnuCpp11,
    GnuCpp14,
    GnuCpp17,
    GnuCpp20,
    GnuCpp23,
}

/// 🔴 `D919`：一枚函数**返回类型**上写下的顶层限定符，按 `-std` 折不折。真源是
/// `gcc/c/c-decl.cc` 的 `grokdeclarator`（C11 DR#423 之后才折）：
/// `if (flag_isoc23) quals_used = 0; else if (flag_isoc11) quals_used &= TYPE_QUAL_ATOMIC;`
/// ⇒ 三档：**全留**（C99 及以前）／**只留 `_Atomic`**（C11／C17）／**全折**（C23）。
/// 本站实测的落点在 `.work_tmp/st_d919/yy_pre_*.jsonl`（二十形 × 七档）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RetQualFold {
    /// C99 及以前：写下的顶层 qual 留在返回类型上 ⇒ 两枚名子的 qual 不成对就是 `conflicting types`。
    Keep,
    /// C11／C17：只有 `_Atomic` 留下。
    KeepAtomic,
    /// C23：全折 ⇒ 本问一字不问。
    #[default]
    Fold,
}

impl StdMode {
    /// 🔴 `D919` 档位旗的唯一分配处（一枚旗一处分配；C++ 一族不走本问 ⇒ 一律 `Fold`）。
    pub fn ret_qual_fold(self) -> RetQualFold {
        match self {
            StdMode::C23 | StdMode::Gnu23 | StdMode::C2Y | StdMode::GnuC2Y => RetQualFold::Fold,
            StdMode::C11 | StdMode::Gnu11 | StdMode::C17 | StdMode::Gnu17 => {
                RetQualFold::KeepAtomic
            },
            StdMode::C89 | StdMode::Gnu89 | StdMode::C99 | StdMode::Gnu99 => RetQualFold::Keep,
            _ => RetQualFold::Fold,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            StdMode::C89 => "c89",
            StdMode::Gnu89 => "gnu89",
            StdMode::C99 => "c99",
            StdMode::Gnu99 => "gnu99",
            StdMode::C11 => "c11",
            StdMode::Gnu11 => "gnu11",
            StdMode::C17 => "c17",
            StdMode::Gnu17 => "gnu17",
            StdMode::C23 => "c23",
            StdMode::Gnu23 => "gnu23",
            StdMode::C2Y => "c2y",
            StdMode::GnuC2Y => "gnu2y",
            StdMode::Cpp11 => "c++11",
            StdMode::Cpp14 => "c++14",
            StdMode::Cpp17 => "c++17",
            StdMode::Cpp20 => "c++20",
            StdMode::Cpp23 => "c++23",
            StdMode::GnuCpp11 => "gnu++11",
            StdMode::GnuCpp14 => "gnu++14",
            StdMode::GnuCpp17 => "gnu++17",
            StdMode::GnuCpp20 => "gnu++20",
            StdMode::GnuCpp23 => "gnu++23",
        }
    }

    /// Returns true if this is a C++ standard mode (not C).
    pub fn is_cpp(self) -> bool {
        matches!(
            self,
            StdMode::Cpp11
                | StdMode::Cpp14
                | StdMode::Cpp17
                | StdMode::Cpp20
                | StdMode::Cpp23
                | StdMode::GnuCpp11
                | StdMode::GnuCpp14
                | StdMode::GnuCpp17
                | StdMode::GnuCpp20
                | StdMode::GnuCpp23
        )
    }

    /// Returns the `__cplusplus` value for C++ modes, or None for C modes.
    pub fn cplusplus_value(self) -> Option<&'static str> {
        match self {
            StdMode::Cpp11 | StdMode::GnuCpp11 => Some("201103L"),
            StdMode::Cpp14 | StdMode::GnuCpp14 => Some("201402L"),
            StdMode::Cpp17 | StdMode::GnuCpp17 => Some("201703L"),
            StdMode::Cpp20 | StdMode::GnuCpp20 => Some("202002L"),
            StdMode::Cpp23 | StdMode::GnuCpp23 => Some("202302L"),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TargetTriple {
    pub arch: Arch,
    pub vendor: String, // "unknown" or "pc" or "apple"
    pub os: Os,
    pub abi: Abi,
    /// x86 的代码宽度覆盖：0 = 按 arch 的自然宽度（x86_64 ⇒ 64），32 = `-m32`/`-m16`。
    ///
    /// 为什么放在 triple 上而不是另起一个开关：`-m32` 改变的是**目标 ABI** 而不只是
    /// 一条驱动旗标 —— 预定义宏、指针宽度、`__i386__`/`__x86_64__` 的选择全跟着它走。
    /// 内核 realmode 的 `verify_cpu.S` 就用 `#ifndef __x86_64__` 圈住 32 位专用序列：
    /// 若仍定义 `__x86_64__`，那 14 条指令会被整段裁掉（实测 `.text` 少 28 字节）。
    /// C 输入的 32 位代码生成仍硬错 E0319（dcc 没有 32/16 位后端），这里只服务
    /// 「汇编输入 + `as --32`」这条路。
    pub x86_bits: u8,
}

impl TargetTriple {
    /// 自然宽度（未指定 `-m32`/`-m16`）：0 表示让 `arch` 决定。
    pub const NATIVE_BITS: u8 = 0;

    /// 是否处于 x86 的 ILP32 模式（`-m32` 或 `-m16`；只对 x86 有效）。
    ///
    /// `-m16` 同样把目标 ABI 换成 ILP32（`__i386__` / 4 字节指针），只是指令流
    /// 宽度为 16 位；预处理器与前端只看 ABI 口径，因此两者共用这一判据。
    pub fn is_x86_32_mode(&self) -> bool {
        matches!(self.arch, Arch::X86_64) && matches!(self.x86_bits, 16 | 32)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    X86_64,
    AArch64,
    RiscV64,
    RiscV32,
    Mips64,
    Mips,
    Arm,
}

impl Default for Arch {
    fn default() -> Self {
        Arch::host()
    }
}

impl Arch {
    /// 本机目标。`TargetTriple::host()` 与 `ParseOptions::default()` 共用这一枚真源：
    /// 🔴 `D980` 之后说明符那一族要按目标问「这枚拼写在不在位」，缺省值因此必须是本机而非硬编码。
    pub fn host() -> Self {
        #[cfg(target_arch = "aarch64")]
        return Arch::AArch64;
        #[allow(unreachable_code)]
        Arch::X86_64
    }

    /// 全量枚举: 用于任何需要"遍历所有已知架构"的场景 (能力表、清单一致性测试、
    /// `--print-supported-targets`)。**新增架构时必须同步本表**，否则
    /// `codegen::registry::registry_backend_list_is_consistent` 会报错。
    pub const ALL: [Arch; 7] = [
        Arch::X86_64,
        Arch::AArch64,
        Arch::RiscV64,
        Arch::RiscV32,
        Arch::Mips64,
        Arch::Mips,
        Arch::Arm,
    ];

    /// 两类语义
    ///   * has_backend == true  : 该 arch 有完整 codegen 后端，emit() 会成功
    ///   * has_backend == false : 仅解析 triple (在 --target / 交叉编译场景
    ///     中合法),emit() 会 panic 报清楚
    ///
    /// 之所以区分而不是直接拒绝 mips/arm triple: Linux kernel 编译链
    /// 经常在 host 端用 --target 探测目标架构，只解析不解码能避免误伤。
    pub fn has_backend(self) -> bool {
        match self {
            Arch::X86_64 => true,
            Arch::AArch64 | Arch::Arm => true,
            Arch::RiscV64 | Arch::Mips64 | Arch::Mips => true,
            // RiscV32 backend is not yet implemented
            Arch::RiscV32 => false,
        }
    }

    /// 在 has_backend() == false 时的统一报错文本
    pub fn backend_missing_msg(self) -> String {
        // RiscV32 is now disabled - update supported list accordingly
        format!(
            "target arch {:?} is parsed but has no codegen backend \
             (supported backends: x86_64, aarch64, riscv64, mips, mips64, arm)",
            self
        )
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Linux,
    Freestanding,
    Windows,
    Macos,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Abi {
    Gnu,
    Musl,
    Eabi,
    Eabihf,
    Msvc,
    Darwin,
}

impl TargetTriple {
    pub fn host() -> Self {
        // 大多数情况下 host == target (本地编译)
        // 跨编译由 --target=xxx-... 显式指定
        #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
        return Self {
            arch: Arch::host(),
            vendor: "unknown".into(),
            os: Os::Linux,
            abi: Abi::Gnu,
            x86_bits: Self::NATIVE_BITS,
        };
        #[cfg(all(target_arch = "aarch64", target_os = "linux"))]
        return Self {
            arch: Arch::host(),
            vendor: "unknown".into(),
            os: Os::Linux,
            abi: Abi::Gnu,
            x86_bits: Self::NATIVE_BITS,
        };
        #[cfg(all(target_arch = "x86_64", target_os = "windows"))]
        return Self {
            arch: Arch::host(),
            vendor: "pc".into(),
            os: Os::Windows,
            abi: Abi::Msvc,
            x86_bits: Self::NATIVE_BITS,
        };
        // 兜底: 用 unreachable!() 抑制 dead_code 警告, 只在支持的目标上编译
        #[allow(unreachable_code)]
        {
            let _ = Abi::Gnu; // 抑制 Abi unused 警告
            Self {
                arch: Arch::host(),
                vendor: "unknown".into(),
                os: Os::Linux,
                abi: Abi::Gnu,
                x86_bits: Self::NATIVE_BITS,
            }
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        // 形如: x86_64-unknown-linux-gnu, aarch64-linux-gnu, riscv64-linux-gnu
        // bare-metal: arm-none-eabi, riscv32-unknown-elf, thumbv7m-none-eabihf
        let parts: Vec<&str> = s.split('-').collect();
        if parts.len() < 3 {
            return Err(format!("bad target: {}", s));
        }
        let arch = match parts[0] {
            "x86_64" | "amd64" => Arch::X86_64,
            "aarch64" | "arm64" => Arch::AArch64,
            "riscv64" => Arch::RiscV64,
            "riscv32" => Arch::RiscV32,
            "mips64" => Arch::Mips64,
            "mips" => Arch::Mips,
            "arm" | "armv7" | "thumbv7m" | "thumbv7em" | "thumbv6m" | "thumbv8m" => Arch::Arm,
            other => return Err(format!("unknown arch: {}", other)),
        };
        // Determine if this is a 3-part bare-metal triple
        // (arch-vendor-abi, no OS component) vs 4-part standard triple.
        // 3-part detection: last part is an ABI name (eabi/eabihf/elf)
        // and second-to-last is a vendor (none/unknown).
        let is_3part_bare_metal = parts.len() == 3 && matches!(parts[2], "eabi" | "eabihf" | "elf");
        let (os, abi, vendor) = if is_3part_bare_metal {
            // 3-part bare-metal: arch-vendor-abi (e.g. arm-none-eabi)
            let vendor = parts[1].to_string();
            let abi = match parts[2] {
                "eabi" | "elf" => Abi::Eabi,
                "eabihf" => Abi::Eabihf,
                _ => unreachable!(),
            };
            (Os::Freestanding, abi, vendor)
        } else {
            let os = match parts[parts.len() - 2] {
                "linux" | "linux-gnu" | "linux-musl" => Os::Linux,
                "freestanding" | "elf" | "none" => Os::Freestanding,
                "windows" | "win32" => Os::Windows,
                "darwin" | "apple" => Os::Macos,
                other => return Err(format!("unknown os: {}", other)),
            };
            let abi = match parts[parts.len() - 1] {
                "gnu" | "gnuabi99" | "gnuabi64" | "gnuabin32" | "gnueabi" | "gnueabihf" => Abi::Gnu,
                "musl" => Abi::Musl,
                "eabi" | "elf" => Abi::Eabi,
                "eabihf" => Abi::Eabihf,
                "msvc" => Abi::Msvc,
                "darwin" => Abi::Darwin,
                // mips/o32/o64/n32 等扁平 abi 也归到 Gnu 桶里
                o32_or_o64 if o32_or_o64.starts_with("o") => Abi::Gnu,
                other => return Err(format!("unknown abi: {}", other)),
            };
            let vendor = if parts.len() >= 4 {
                parts[1].to_string()
            } else {
                "unknown".into()
            };
            (os, abi, vendor)
        };
        Ok(Self {
            arch,
            vendor,
            os,
            abi,
            x86_bits: Self::NATIVE_BITS,
        })
    }

    pub fn as_str(&self) -> String {
        format!(
            "{}-{}-{}-{}",
            arch_name(self.arch),
            self.vendor,
            os_name(self.os),
            abi_name(self.abi)
        )
    }

    /// 当 abi == Musl 时, 返回 musl 动态加载器在 sysroot 内的相对路径.
    /// 例: x86_64-linux-musl -> "lib/ld-musl-x86_64.so.1".
    /// 其它 abi 返回 None.
    pub fn musl_loader_path(&self) -> Option<String> {
        if self.abi != Abi::Musl {
            return None;
        }
        let arch = match self.arch {
            Arch::X86_64 => "x86_64",
            Arch::AArch64 => "aarch64",
            Arch::RiscV64 => "riscv64",
            Arch::RiscV32 => "riscv32",
            Arch::Arm => "armhf",
            // musl 官方仓库在 mips 上游未提供, 返回 None 保持保守
            Arch::Mips | Arch::Mips64 => return None,
        };
        Some(format!("lib/ld-musl-{}.so.1", arch))
    }
}

pub fn arch_name(a: Arch) -> &'static str {
    match a {
        Arch::X86_64 => "x86_64",
        Arch::AArch64 => "aarch64",
        Arch::RiscV64 => "riscv64",
        Arch::RiscV32 => "riscv32",
        Arch::Mips64 => "mips64",
        Arch::Mips => "mips",
        Arch::Arm => "arm",
    }
}
pub fn os_name(o: Os) -> &'static str {
    match o {
        Os::Linux => "linux",
        Os::Freestanding => "freestanding",
        Os::Windows => "windows",
        Os::Macos => "darwin",
    }
}
pub fn abi_name(a: Abi) -> &'static str {
    match a {
        Abi::Gnu => "gnu",
        Abi::Musl => "musl",
        Abi::Eabi => "eabi",
        Abi::Eabihf => "eabihf",
        Abi::Msvc => "msvc",
        Abi::Darwin => "darwin",
    }
}

/// 响应文件 (response file) 展开: 将 `@file` 参数替换为文件内容。
///
/// GCC 兼容语义:
/// - 参数中以 `@file` 形式出现时, 读取 `file` 的内容并插入参数列表
/// - 文件内参数以空白 (空格/Tab/换行) 分隔
/// - 支持双引号和单引号包裹含空白的参数
/// - 双引号内支持 `\\` 和 `\"` 转义
/// - `#` 开头的行视为注释, 跳过
/// - 支持递归展开 (文件内再含 `@file`)
/// - 递归深度上限 64 层, 防止循环引用
const MAX_RESPONSE_DEPTH: u32 = 64;

/// 将响应文件内容分词为参数列表。
///
/// 分词规则:
/// - 空白字符 (空格/Tab/换行) 分隔参数
/// - 双引号 `"..."` 内的空白不分割, 支持 `\\`、`\"`、`\n`、`\t`、`\r` 转义
/// - 单引号 `'...'` 内的空白不分割, 无转义
/// - 非引号内的 `\` 转义下一个字符
/// - 行尾反斜杠 (`\` 后紧跟 `\n`) 为行续行: 删除两个字符使逻辑行跨物理行
/// - `#` 开头的行 (行首或前导空白后) 视为注释, 跳到行尾
fn tokenize_response_content(content: &str) -> Vec<String> {
    // 预处理: 行续行 — `\` + `\n` 删除, 使逻辑行跨物理行
    // 同时处理 `\` + `\r\n` (Windows 行尾)
    let preprocessed = preprocess_line_continuations(content);

    let mut args: Vec<String> = Vec::new();
    let chars: Vec<char> = preprocessed.chars().collect();
    let len = chars.len();
    let mut i = 0;

    while i < len {
        // 跳过空白
        if chars[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // 跳过注释行: 行首或前导空白后遇到 #
        if chars[i] == '#' {
            while i < len && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        // 解析一个参数
        let mut arg = String::new();
        while i < len && !chars[i].is_ascii_whitespace() {
            if chars[i] == '"' {
                // 双引号字符串
                i += 1;
                while i < len && chars[i] != '"' {
                    if chars[i] == '\\' && i + 1 < len {
                        match chars[i + 1] {
                            '\\' | '"' => {
                                arg.push(chars[i + 1]);
                                i += 2;
                            },
                            'n' => {
                                arg.push('\n');
                                i += 2;
                            },
                            't' => {
                                arg.push('\t');
                                i += 2;
                            },
                            'r' => {
                                arg.push('\r');
                                i += 2;
                            },
                            _ => {
                                arg.push('\\');
                                arg.push(chars[i + 1]);
                                i += 2;
                            },
                        }
                    } else {
                        arg.push(chars[i]);
                        i += 1;
                    }
                }
                if i < len {
                    i += 1; // 跳过结束引号
                }
            } else if chars[i] == '\'' {
                // 单引号字符串 (无转义)
                i += 1;
                while i < len && chars[i] != '\'' {
                    arg.push(chars[i]);
                    i += 1;
                }
                if i < len {
                    i += 1; // 跳过结束引号
                }
            } else if chars[i] == '\\' && i + 1 < len {
                // 引号外的反斜杠转义: 识别 \n \t \r 转义序列
                match chars[i + 1] {
                    'n' => {
                        arg.push('\n');
                        i += 2;
                    },
                    't' => {
                        arg.push('\t');
                        i += 2;
                    },
                    'r' => {
                        arg.push('\r');
                        i += 2;
                    },
                    _ => {
                        arg.push(chars[i + 1]);
                        i += 2;
                    },
                }
            } else {
                arg.push(chars[i]);
                i += 1;
            }
        }
        if !arg.is_empty() {
            args.push(arg);
        }
    }
    args
}

/// 预处理行续行: 删除 `\` + `\n` (Unix) 和 `\` + `\r\n` (Windows) 序列。
/// 这使逻辑行可以跨越多行物理行。
fn preprocess_line_continuations(content: &str) -> String {
    let mut result = String::with_capacity(content.len());
    let chars: Vec<char> = content.chars().collect();
    let len = chars.len();
    let mut i = 0;
    while i < len {
        if chars[i] == '\\' && i + 1 < len {
            if chars[i + 1] == '\n' {
                // Unix 行续行: `\` + `\n` → 删除
                i += 2;
                continue;
            } else if chars[i + 1] == '\r' && i + 2 < len && chars[i + 2] == '\n' {
                // Windows 行续行: `\` + `\r\n` → 删除
                i += 3;
                continue;
            }
        }
        result.push(chars[i]);
        i += 1;
    }
    result
}

/// 递归展开参数列表中的 `@file` 引用。
fn expand_response_files_impl(args: &[String], depth: u32) -> Result<Vec<String>, CliError> {
    if depth > MAX_RESPONSE_DEPTH {
        return Err(CliError::new(&format!(
            "response file recursion limit ({}) exceeded",
            MAX_RESPONSE_DEPTH
        )));
    }
    let mut result: Vec<String> = Vec::with_capacity(args.len());
    for arg in args {
        if let Some(path) = arg.strip_prefix('@') {
            if path.is_empty() {
                // 裸 `@` 不展开, 保留原样
                result.push(arg.clone());
                continue;
            }
            let content = if path == "-" {
                // `@-` 从 stdin 读取
                use std::io::Read;
                let mut buf = String::new();
                std::io::stdin()
                    .read_to_string(&mut buf)
                    .map_err(|e| CliError::new(&format!("cannot read stdin for @-: {}", e)))?;
                buf
            } else {
                std::fs::read_to_string(path).map_err(|e| {
                    CliError::new(&format!("cannot read response file '{}': {}", path, e))
                })?
            };
            let tokens = tokenize_response_content(&content);
            // 递归展开
            let expanded = expand_response_files_impl(&tokens, depth + 1)?;
            result.extend(expanded);
        } else {
            result.push(arg.clone());
        }
    }
    Ok(result)
}

/// 展开参数列表中的 `@file` 响应文件引用。
///
/// 这是外部入口, 从 depth=0 开始递归。
fn expand_response_files(args: &[String]) -> Result<Vec<String>, CliError> {
    expand_response_files_impl(args, 0)
}

/// 已知 GCC/Clang -m* 机器选项白名单。
/// 这些选项被 DCC 安全忽略（不产生效果但不报警告）。
fn is_known_m_option(opt: &str) -> bool {
    // 精确匹配
    if matches!(
        opt,
        "-mno-red-zone"
            | "-mred-zone"
            | "-m64"
            | "-m32"
            | "-m16"
            | "-mno-sse"
            | "-mno-sse2"
            | "-mno-sse3"
            | "-mno-ssse3"
            | "-mno-sse4"
            | "-mno-sse4.1"
            | "-mno-sse4.2"
            | "-mno-avx"
            | "-mno-avx2"
            | "-mno-avx512f"
            | "-mno-mmx"
            | "-mno-3dnow"
            | "-mno-fma"
            | "-msoft-float"
            | "-mhard-float"
            | "-mno-fp-ret-in-387"
            | "-mfpmath=sse"
            | "-mfpmath=387"
            | "-mno-80387"
            | "-mthumb"
            | "-marm"
            | "-mno-unaligned-access"
            | "-munaligned-access"
            | "-mno-outline-atomics"
            | "-moutline-atomics"
            | "-mno-tls-direct-seg-refs"
            | "-mno-global-merge"
            | "-mglobal-merge"
            | "-mno-omit-leaf-frame-pointer"
            | "-momit-leaf-frame-pointer"
            | "-mstack-protector-guard=tls"
            | "-mstack-protector-guard=global"
            | "-mstack-protector-guard-reg=sp"
            | "-mstack-protector-guard-offset=0"
            | "-mno-vsx"
            | "-mno-altivec"
            | "-mno-isa"
            | "-mno-crypto"
            | "-mno-htm"
            | "-mfix-cortex-a53-835769"
            | "-mno-fix-cortex-a53-835769"
            | "-mfix-cortex-a53-843419"
            | "-mno-fix-cortex-a53-843419"
            | "-mno-sve"
            | "-mno-sve2"
            | "-mno-lse"
            | "-mno-relax"
            | "-mrelax"
            | "-mno-strict-align"
            | "-mstrict-align"
            | "-mno-branch-protection"
            | "-mbranch-protection=none"
            | "-mno-sign-return-address"
            | "-msign-return-address=none"
            | "-mno-prefetch"
            | "-mprefetch"
            | "-mno-ms-bitfields"
            | "-mms-bitfields"
            | "-mno-app-regs"
            | "-mapp-regs"
            | "-mno-faster-structs"
            | "-mfaster-structs"
            | "-mno-ieee-fp"
            | "-mieee-fp"
            | "-mno-long-calls"
            | "-mlong-calls"
            | "-mno-short-calls"
            | "-mshort-calls"
            | "-mno-tls-direct-seg-refs"
            | "-maccumulate-outgoing-args"
            | "-mno-accumulate-outgoing-args"
            | "-mno-align-stringops"
            | "-malign-stringops"
            | "-mno-inline-all-stringops"
            | "-minline-all-stringops"
            | "-mno-push-args"
            | "-mpush-args"
            | "-mno-stack-arg-probe"
            | "-mstack-arg-probe"
            | "-mno-dwarf2-asm"
            | "-mdwarf2-asm"
            | "-mno-tune"
            // 以下五条是内核在 `CONFIG_CC_VERSION_TEXT="dcc …"` + `CONFIG_CC_IS_CLANG=y`
            // 下经 `cc-option` 探测成功后必传的 **clang 专属**机器旗标。写进已知表而不是
            // 继续刷 warning 的理由（每条都是「对本后端无可观察语义」，不是「懒得实现」）：
            //   * `-mskip-rax-setup` —— clang 的优化提示（叶子函数省掉 `%eax` 清零），
            //     dcc 的帧/返回值发射本来就按自己的规则走，没有这个开关的对应物；
            //   * `-mindirect-branch-cs-prefix` —— clang 给它自己生成的蹦床调用套一个 `2e`
            //     前缀当标记。本端不需要这个标记：objtool 的 `arch_is_retpoline`
            //     （`tools/objtool/arch/x86/decode.c:912`）按**符号名前缀** `__x86_indirect_`
            //     认站点并据此造 `.retpoline_sites`，内核 `patch_retpoline()` 也是从调用位移
            //     解出目标蹦床，两处都不看段前缀；
            //   * `-mretpoline`（**内联** retpoline，内核只给 vDSO 传这一形，见
            //     `arch/x86/Makefile:21` 的 RETPOLINE_VDSO_CFLAGS）—— 内联那 16 字节
            //     `call/pause;lfence;lea;push;ret` 序列本端**未实现**；vDSO 是独立链接的
            //     共享对象，拿不到 `arch/x86/lib/retpoline.S` 里的外部蹦床，所以既不能按
            //     外联形发（会留未定义符号），也不能当已实现。这笔账记在
            //     `docs/guides/kernel_build_guide.md`，vDSO 里若出现 C 层间接分支就是它未修的现场。
            // 注意 `-mretpoline-external-thunk` **不在**这张表里了：它有真语义（见下面那条
            // 解析臂），把它留在「无可观察语义」的名单里正是 记的那条错判。
            //   * `-mno-sse4a` —— 关掉一个 dcc 本来就不发的指令族（AMD SSE4a）。
            // 未知 `-m` 依旧报 `unknown -m option ignored`，这里只是把已经逐个判定过
            // 安全的那批固定下来，不再每坐 2858 个 TU 刷一遗（实测 localmodconfig 全树
            // 这六条共刷出 17 148 行）。
            | "-mskip-rax-setup"
            | "-mretpoline"
            | "-mindirect-branch-cs-prefix"
            | "-mno-sse4a"
    ) {
        return true;
    }
    // 前缀匹配: -march=, -mcpu=, -mtune=, -mcmodel=, -mabi=, -mfpu= 等
    let known_prefixes = [
        "-march=",
        "-mcpu=",
        "-mtune=",
        "-mcmodel=",
        "-mabi=",
        "-mfpu=",
        "-mfloat-abi=",
        "-mmmu=",
        "-mpid=",
        "-msmall-data-limit=",
        "-mbranch-cost=",
        "-mstack-protector-guard=",
        "-mstack-protector-guard-reg=",
        "-mstack-protector-guard-offset=",
        // `-mstack-protector-guard-symbol=__ref_stack_chk_guard`：指定 canary 符号名。
        // 真语义在解析臂里（发 `%gs:sym(%rip)`），这里只负责让「带值旗标」不报未知。
        "-mstack-protector-guard-symbol=",
        // `-mstack-alignment=N`：clang 的栈对齐粒度。dcc 的帧布局与对齐由自己的
        // `Target`/帧预算规则决出（内核实际传 8/4，都是比默认对齐更宽的要求），
        // 接受但不改变发射，与历史行为一致。
        "-mstack-alignment=",
        "-mbranch-protection=",
        "-msign-return-address=",
        "-msve-vector-bits=",
        "-moverride=",
        "-mtrace=",
        "-mfix-cortex-a53=",
        "-mgeneral-regs-only",
    ];
    known_prefixes.iter().any(|p| opt.starts_with(p))
}

/// 已知 GCC/Clang -f* 选项白名单。
/// 这些选项被 DCC 安全忽略（不产生效果但不报警告）。
fn is_known_f_option(opt: &str) -> bool {
    // 精确匹配
    if match opt {
        // 已在上层单独处理的选项（不应到达这里，但保险起见列出）
        "-fno-plt" | "-fplt" |
        "-ftrampolines" | "-fno-trampolines" |
        // PIC/PIE
        "-fpic" | "-fPIC" | "-fpie" | "-fPIE" | "-fno-pic" | "-fno-PIC" |
        "-fno-pie" | "-fno-PIE" |
        // 栈保护
        "-fstack-protector" | "-fstack-protector-all" |
        "-fstack-protector-strong" | "-fno-stack-protector" |
        // 内联
        "-fno-inline" | "-finline-functions" |
        "-fno-inline-functions" | "-finline-small-functions" |
        "-fno-inline-small-functions" |
        // 严格别名
        "-fstrict-aliasing" | "-fno-strict-aliasing" |
        // 溢出陷阱
        "-ftrapv" | "-fno-trapv" |
        "-fwrapv" | "-fno-wrapv" |
        // 省略帧指针
        "-fomit-frame-pointer" | "-fno-omit-frame-pointer" |
        // 重定位
        "-fno-readonly-after-reloc" |
        // 合并常量
        "-fmerge-all-constants" | "-fno-merge-all-constants" |
        "-fmerge-constants" | "-fno-merge-constants" |
        // 函数 sections
        "-ffunction-sections" | "-fno-function-sections" |
        "-fdata-sections" | "-fno-data-sections" |
        // 通用
        "-fno-common" | "-fcommon" |
        "-fno-builtin" | "-fbuiltin" |
        "-fno-builtin-printf" | "-fno-builtin-memcpy" |
        "-fno-builtin-memset" | "-fno-builtin-strlen" |
        "-fno-builtin-malloc" | "-fno-builtin-free" |
        "-fno-builtin-fprintf" | "-fno-builtin-sprintf" |
        "-fno-ident" | "-fident" |
        "-ffast-math" | "-fno-fast-math" |
        "-fmath-errno" | "-fno-math-errno" |
        "-ftrapping-math" | "-fno-trapping-math" |
        "-fsigned-char" | "-funsigned-char" |
        "-fsigned-bitfields" | "-funsigned-bitfields" |
        "-fshort-enums" | "-fno-short-enums" |
        "-fshort-wchar" | "-fno-short-wchar" |
        "-fno-strict-overflow" | "-fstrict-overflow" |
        "-fno-aggressive-loop-optimizations" |
        "-faggressive-loop-optimizations" |
        "-fno-delete-null-pointer-checks" |
        "-fdelete-null-pointer-checks" |
        "-fno-guess-branch-probability" |
        "-fguess-branch-probability" |
        "-fno-peephole" | "-fpeephole" |
        "-fno-peephole2" | "-fpeephole2" |
        "-fno-toplevel-reorder" | "-ftoplevel-reorder" |
        "-fno-unit-at-a-time" | "-funit-at-a-time" |
        "-fno-exceptions" | "-fexceptions" |
        "-fno-rtti" | "-frtti" |
        "-fno-asynchronous-unwind-tables" |
        "-fasynchronous-unwind-tables" |
        "-fno-unwind-tables" | "-funwind-tables" |
        "-fno-stack-check" | "-fstack-check" |
        "-fno-stack-limit" |
        "-fno-hosted" | "-fhosted" |
        "-ffreestanding" | "-fno-freestanding" |
        "-fno-openmp" | "-fopenmp" |
        "-fno-openacc" | "-fopenacc" |
        "-fno-dollars-in-identifiers" |
        "-fdollars-in-identifiers" |
        "-fno-leading-underscore" | "-fleading-underscore" |
        "-fno-record-gcc-switches" |
        "-frecord-gcc-switches" |
        "-fno-strict-concurrency" |
        "-fstrict-concurrency" |
        "-fno-objc-arc" | "-fobjc-arc" |
        "-fno-objc-exceptions" |
        "-fno-objc-msgsend-selector-stubs" |
        "-fno-keep-inline-dllexport" |
        "-fno-keep-inline-functions" |
        "-fno-keep-static-consts" |
        "-fkeep-static-consts" |
        "-fno-ivopts" | "-fivopts" |
        "-fno-loop-optimize" | "-floop-optimize" |
        "-fno-crossjumping" | "-fcrossjumping" |
        "-fno-if-conversion" | "-fif-conversion" |
        "-fno-if-conversion2" | "-fif-conversion2" |
        "-fno-rerun-cse-after-loop" |
        "-fno-caller-saves" | "-fcaller-saves" |
        "-fno-schedule-insns" | "-fschedule-insns" |
        "-fno-schedule-insns2" | "-fschedule-insns2" |
        "-fno-noop-after-inlining" |
        "-fno-optimize-sibling-calls" |
        "-foptimize-sibling-calls" |
        "-fno-defer-pop" | "-fdefer-pop" |
        "-fno-force-mem" | "-fforce-mem" |
        "-fno-force-addr" | "-fforce-addr" |
        "-fno-thread-jumps" | "-fthread-jumps" |
        "-fno-delayed-branch" | "-fdelayed-branch" |
        "-fno-prefetch-loop-arrays" |
        "-fprefetch-loop-arrays" |
        "-fno-unroll-loops" | "-funroll-loops" |
        "-fno-peel-loops" | "-fpeel-loops" |
        "-fno-move-loop-invariants" |
        "-fmove-loop-invariants" |
        "-fno-loop-interchange" |
        "-floop-interchange" |
        "-fno-loop-strip-mine" |
        "-floop-strip-mine" |
        "-fno-loop-block" | "-floop-block" |
        "-fno-tree-dominator-opts" |
        "-ftree-dominator-opts" |
        "-fno-tree-dse" | "-ftree-dse" |
        "-fno-tree-pre" | "-ftree-pre" |
        "-fno-tree-fre" | "-ftree-fre" |
        "-fno-tree-copy-prop" |
        "-ftree-copy-prop" |
        "-fno-tree-store-copy-prop" |
        "-fno-tree-sink" | "-ftree-sink" |
        "-fno-tree-ter" | "-ftree-ter" |
        "-fno-tree-lrs" | "-ftree-lrs" |
        "-fno-tree-vrp" | "-ftree-vrp" |
        "-fno-tree-ch" | "-ftree-ch" |
        "-fno-tree-loop-optimize" |
        "-ftree-loop-optimize" |
        "-fno-tree-vectorize" | "-ftree-vectorize" |
        "-fno-tree-loop-vectorize" |
        "-ftree-loop-vectorize" |
        "-fno-tree-slp-vectorize" |
        "-ftree-slp-vectorize" |
        "-fno-var-tracking" | "-fvar-tracking" |
        "-fno-var-tracking-assignments" |
        "-fvar-tracking-assignments" |
        "-fno-gcse" | "-fgcse" |
        "-fno-gcse-lm" | "-fgcse-lm" |
        "-fno-gcse-sm" | "-fgcse-sm" |
        "-fno-gcse-las" | "-fgcse-las" |
        "-fno-gcse-after-reload" |
        "-fgcse-after-reload" |
        "-fno-expensive-optimizations" |
        "-fexpensive-optimizations" |
        "-fno-auto-inc-dec" | "-fauto-inc-dec" |
        "-fno-math-errno" | "-fmath-errno" |
        "-fno-trapping-math" | "-ftrapping-math" |
        "-fno-signaling-nans" | "-fsignaling-nans" |
        "-fno-rounding-math" | "-frounding-math" |
        "-fno-strict-aliasing" | "-fstrict-aliasing" |
        "-fno-strict-overflow" | "-fstrict-overflow" |
        "-fno-partial-inlining" | "-fpartial-inlining" |
        "-fno-early-inlining" | "-fearly-inlining" |
        "-fno-inline-functions-called-once" |
        "-finline-functions-called-once" |
        "-fno-ipa-cp" | "-fipa-cp" |
        "-fno-ipa-cp-clone" | "-fipa-cp-clone" |
        "-fno-ipa-pta" | "-fipa-pta" |
        "-fno-ipa-pure-const" | "-fipa-pure-const" |
        "-fno-ipa-reference" | "-fipa-reference" |
        "-fno-ipa-ra" | "-fipa-ra" |
        "-fno-ipa-icf" | "-fipa-icf" |
        "-fno-ipa-modref" | "-fipa-modref" |
        "-fno-lto" | "-flto" |
        "-fno-use-linker-plugin" | "-fuse-linker-plugin" |
        "-fno-fat-lto-objects" | "-ffat-lto-objects" |
        "-fno-split-lto-unit" | "-fsplit-lto-unit" |
        "-fno-devirtualize" | "-fdevirtualize" |
        "-fno-devirtualize-speculatively" |
        "-fdevirtualize-speculatively" |
        "-fno-lifetime-dse" | "-flifetime-dse" |
        "-fno-live-patching" |
        "-fno-semantic-interposition" |
        "-fsemantic-interposition" |
        "-fno-sanitize=all" |
        "-fno-sanitize-undefined-trap-on-error" |
        "-fsanitize-undefined-trap-on-error" |
        "-fno-sanitize-recover=all" |
        "-fno-sanitize-address-use-after-scope" |
        "-fno-stack-clash-protection" |
        "-fstack-clash-protection" |
        "-fno-profile-generate" | "-fprofile-generate" |
        "-fno-profile-use" | "-fprofile-use" |
        "-fno-profile-correction" |
        "-fprofile-correction" |
        "-fno-auto-profile" | "-fauto-profile" |
        "-fno-cx-limited-range" | "-fcx-limited-range" |
        "-fno-cx-fortified-rules" |
        "-fcx-fortified-rules" |
        "-fno-store-merging" | "-fstore-merging" |
        "-fno-ssa-backprop" | "-fssa-backprop" |
        "-fno-ssa-phiopt" | "-fssa-phiopt" |
        "-fno-ssa-coalesce" |
        "-fno-forward-propagate" | "-fforward-propagate" |
        "-fno-reorder-blocks" | "-freorder-blocks" |
        "-fno-reorder-blocks-and-partition" |
        "-freorder-blocks-and-partition" |
        "-fno-reorder-functions" | "-freorder-functions" |
        "-fno-sched-pressure" | "-fsched-pressure" |
        "-fno-sched-spec" | "-fsched-spec" |
        "-fno-shrink-wrap" | "-fshrink-wrap" |
        "-fno-shrink-wrap-separate" |
        "-fshrink-wrap-separate" |
        "-fno-split-paths" | "-fsplit-paths" |
        "-fno-stack-reuse" |
        "-fno-ssa-loop-ivcanon" |
        "-fssa-loop-ivcanon" |
        "-fno-ssa-loop-im" | "-fssa-loop-im" |
        "-fno-ssa-loop-ivopts" |
        "-fssa-loop-ivopts" |
        "-fno-tree-loop-distribute-patterns" |
        "-ftree-loop-distribute-patterns" |
        "-fno-tree-loop-distribution" |
        "-ftree-loop-distribution" |
        "-fno-tree-parallelize-loops" |
        "-ftree-parallelize-loops=" |
        "-fno-unswitch-loops" |
        "-funswitch-loops" |
        "-fno-vect-cost-model" |
        "-fvect-cost-model" |
        "-fno-vtable-verify" |
        "-fvtable-verify" |
        "-fno-web" | "-fweb" |
        "-fno-zero-initialized-in-bss" |
        "-fzero-initialized-in-bss" |
        "-fno-input-charset" |
        "-fexec-charset" | "-fno-exec-charset" |
        "-fwide-exec-charset" | "-fno-wide-exec-charset" |
        "-finput-charset" |
        "-fno-show-column" | "-fshow-column" |
        "-fno-diagnostics-color" |
        "-fdiagnostics-color" |
        "-fno-diagnostics-show-option" |
        "-fdiagnostics-show-option" |
        "-fno-diagnostics-show-caret" |
        "-fdiagnostics-show-caret" |
        "-fno-diagnostics-show-line-numbers" |
        "-fdiagnostics-show-line-numbers" |
        "-fno-diagnostics-parseable-fixits" |
        "-fdiagnostics-parseable-fixits" |
        "-fno-emit-class-debug-always" |
        "-femit-class-debug-always" |
        "-fno-debug-types-section" |
        "-fdebug-types-section" |
        "-fno-eliminate-unused-debug-types" |
        "-feliminate-unused-debug-types" |
        "-fno-eliminate-unused-debug-symbols" |
        "-feliminate-unused-debug-symbols" |
        "-fno-dwarf2-cfi-asm" | "-fdwarf2-cfi-asm" |
        "-fno-asynchronous-unwind-tables" |
        "-fasynchronous-unwind-tables" |
        "-fno-unwind-tables" | "-funwind-tables" |
        "-fno-verbose-asm" | "-fverbose-asm" |
        "-fno-integrated-as" | "-fintegrated-as" |
        "-fno-addrsig" | "-faddrsig" |
        "-fno-unique-section-names" |
        "-funique-section-names" |
        "-fno-coverage" | "-fcoverage" |
        "-fno-test-coverage" | "-ftest-coverage" |
        "-fno-profile-arcs" | "-fprofile-arcs" |
        "-fno-pie" | "-fpie" |
        "-fno-pic-unicode" |
        "-fms-extensions" | "-fno-ms-extensions" |
        "-fms-compatibility" | "-fno-ms-compatibility" |
        "-fms-volatile" | "-fno-ms-volatile" |
        "-fno-builtin-" => true, // -fno-builtin-xxx
        // 内核常用组合
        "-fno-allow-store-data-races" |
        "-fno-strict-flex-array" |
        "-fstrict-flex-arrays=" |
        "-ftrivial-auto-var-init=zero" |
        "-ftrivial-auto-var-init=pattern" |
        "-ftrivial-auto-var-init=uninitialized" |
        "-fno-stack-protector" |
        "-falign-loops" | "-falign-jumps" |
        "-falign-functions" | "-fno-align-functions" |
        "-falign-labels" | "-fno-align-labels" => true,
        _ => false,
    } {
        return true;
    }
    // 前缀匹配
    let known_prefixes = [
        "-falign-loops=",
        "-falign-jumps=",
        "-falign-functions=",
        "-falign-labels=",
        "-fmax-errors=",
        "-fdbg-cnt=",
        "-fira-algorithm=",
        "-fira-region=",
        "-floop-parallelize-all=",
        "-ftracer",
        "-fno-tracer",
        "-fconserve-stack",
        "-fno-conserve-stack",
        "-fno-tree-switch-conversion",
        "-ftree-switch-conversion",
        "-fno-tree-tail-merge",
        "-ftree-tail-merge",
        "-fno-tree-bit-ccp",
        "-ftree-bit-ccp",
        "-fno-tree-ccp",
        "-ftree-ccp",
        // `-fprintf-return-value`：允许把 `__builtin_sprintf` 等的返回值折叠成
        // 常量区间。dcc 的 `printf_return_value` pass 始终开启，这里接受该旗标
        // 以免 gcc.dg 用例刷 "unknown -f option ignored"。
        "-fprintf-return-value",
        "-fno-printf-return-value",
        "-fno-ipa-cp-alien",
        "-fipa-cp-alien",
        "-fipa-cp-clone",
        "-fno-ipa-cp-clone",
        "-fno-ipa-icf-functions",
        "-fipa-icf-functions",
        "-fno-ipa-icf-variables",
        "-fipa-icf-variables",
        "-fno-ipa-pure-const-discover",
        "-fstack-protector-guard=",
        "-fstack-protector-guard-reg=",
        "-fstack-protector-guard-offset=",
        "-fno-sanitize=",
        "-fsanitize=",
        "-fno-sanitize-recover=",
        "-fsanitize-recover=",
        "-fno-sanitize-address=",
        "-fsanitize-address=",
        "-fno-sanitize-coverage=",
        "-fno-sanitize-memory=",
        "-fno-sanitize-thread=",
        "-fno-builtin-",
        "-fno-cfi-",
        "-fcfi-",
        "-fno-kasan-",
        "-fkasan-",
        "-fno-ubsan-",
        "-fubsan-",
        "-fno-orchestrate-",
        "-fmodules",
        "-fno-modules",
        "-fmodule-",
        "-fno-module-",
        "-fexperimental-library",
        "-fno-experimental-library",
        "-fvisibility=",
        "-fno-visibility=",
        "-fno-visibility-inlines-hidden",
        "-fvisibility-inlines-hidden",
        "-fno-rtti-data",
        "-frtti-data",
        "-fno-objc-runtime=",
        "-fobjc-runtime=",
        "-fobjc-call-cxx-cdtors",
        "-fno-objc-call-cxx-cdtors",
        "-fprofile-",
        "-fno-profile-",
        "-finstrument-functions",
        "-fno-instrument-functions",
        "-fpatchable-function-entry=",
        "-fno-optimize-",
        "-foptimize-",
        "-fno-lifetime-",
        "-flifetime-",
        "-fno-strict-",
        "-fstrict-",
        "-fno-diagnostics-",
        "-fdiagnostics-",
        "-fno-code-model-",
        "-fcode-model-",
        "-fno-sanitize-address-field-padding",
        "-fsanitize-address-field-padding=",
        "-fno-implicit-modules",
        "-fimplicit-modules",
        "-fno-implicit-module-maps",
        "-fimplicit-module-maps",
        "-fprebuilt-module-path=",
        "-fprebuilt-implicit-modules",
        "-fno-prebuilt-implicit-modules",
        "-fmodule-map-file=",
        "-fno-module-map-file=",
        // `-fzero-init-padding-bits=all`（clang）：要结构体填充位也被零初始化。dcc 的
        // `-ftrivial-auto-var-init=zero` 同样只是接受不插桩（见上），且 padding 位的内容
        // 在 C 里本就未定，不产生可观察差别。内核实际传的只有 `=all`，按前缀固定。
        "-fzero-init-padding-bits=",
        // `-fplan9-extensions`：Plan 9 的嵌套 struct/匿名字段写法，内核仅在
        // `tools/` 一处用（且那一处并不依赖该旗标才能解析），接受不实现不报警。
        "-fplan9-extensions",
        // `-finline-stringops[=memcpy|memcmp|memmove|memset|strlen...]`：要求把
        // 指定 stringop 内联展开（消除对库函数的调用）。dcc 不实现 stringop 内联，
        // 正确性不受影响（库调用本就对），只影响 gcc.dg inline-mem-* 的 dg-final
        // `scan-assembler-not` 断言。它是已知选项而非未知旗标，不该每编译一个
        // 用例就刷两条 "unknown -f option ignored"。
        "-finline-stringops",
    ];
    known_prefixes
        .iter()
        .any(|p| !p.is_empty() && opt.starts_with(p))
}

/// `-x` 的语言名映射。分开写 (`-x c`) 与紧贴写 (`-xc`) 共用这一份，
/// 避免两个入口的接受集合漂移（以前紧贴写直接报 unknown flag）。
fn input_lang_from_name(name: &str) -> Result<InputLang, CliError> {
    Ok(match name {
        "assembler" => InputLang::Assembler,
        "assembler-with-cpp" => InputLang::AssemblerWithCpp,
        "c" | "c-header" => InputLang::C,
        "c++" | "cpp" | "cxx" | "c++-header" | "c++-system-header" | "c++-user-header" => {
            InputLang::Cpp
        },
        other => return Err(CliError::new(&format!("unsupported -x language: {}", other))),
    })
}

/// `-O2+` 是否在**单个编译单元内部**开多线程发码。
///
/// 默认**关**。与 GCC/cc1 同口径：一个编译单元 = 一个线程，跨文件并行交给外层
/// `make -j`（内核 Kbuild 本来就这么调度）。实测本仓的分块并行在真实内核 TU 上是
/// 净亏损，原因是 `compile_func` 里两处程序级扫描（`collect_addr_escaped` /
/// `collect_asm_operand_names`）在并行 worker 中每个函数都重算一遍（`done` 位随
/// 新建的 Codegen 一起重置），叠加 `emit_func_chunk` 每函数克隆整份发射上下文：
///
/// | TU | 串行 墙钟/CPU | 并行 墙钟/CPU |
/// |---|---|---|
/// | `net/core/dev.i -O2` | 10.01 s / 9.65 s | 13.89 s / 52.57 s |
/// | `kernel/sched/core.i -O2` | 9.27 s / 8.91 s | 13.22 s / 57.70 s |
/// | `fs/open.i -O2` | 2.17 s / 2.00 s | 2.68 s / 5.75 s |
///
/// 另有未修的不变式缺口（并行与串行的 `.o` 不逐字节相同，`tests/targets/reproducibility.rs`
/// 里记为 N10），所以并行不能回到默认值 —— 它现在只是显式 opt-in。
/// * `DCC_PARALLEL=1`：显式请求并行；
/// * `DCC_NO_PARALLEL=1`：仍然是否决开关（优先级更高，老脚本不受影响）。
fn parallel_codegen_requested() -> bool {
    if std::env::var_os("DCC_NO_PARALLEL").is_some() {
        return false;
    }
    matches!(
        std::env::var("DCC_PARALLEL").as_deref(),
        Ok("1") | Ok("true") | Ok("yes") | Ok("on")
    )
}
