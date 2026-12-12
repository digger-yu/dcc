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
    /// -fpic/-fPIC/-fpie/-fPIE: 位置无关代码模式。
    ///
    /// 唯一的消费者是稠密 switch 的跳表降级（`ssa::structure`）：表项是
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
            //     `docs/kernel_build_guide.md`，vDSO 里若出现 C 层间接分支就是它未修的现场。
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
/// 另有未修的不变式缺口（并行与串行的 `.o` 不逐字节相同，`tests/reproducibility.rs`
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

pub fn parse(args: &[String]) -> Result<Config, CliError> {
    // 响应文件展开: @file -> 文件内容分词后的参数列表
    let expanded = expand_response_files(args)?;
    let args = &expanded;
    let mut inputs: Vec<PathBuf> = vec![];
    let mut output = PathBuf::from("a.out");
    let mut output_explicit = false;
    let mut opt: u8 = 0;
    let mut size_opt = false;
    // `D813`：默认档跟着 gcc 15 走 —— gcc 15.3.0 裸档即 `-std=gnu23`（实测 `__STDC_VERSION__` 交 `202311L`），
    // 本站从前裸档是 gnu11 ⇒ C23 的拼法（`thread_local`／两参 `static_assert`／推导位 `auto`）在默认档被拒 = 过拒真程序。
    // 内核那一路不受影响：它自己带 `-std=gnu11`（explicit 那一支照旧走 `StdMode::Gnu11`）。
    let mut std = StdMode::Gnu23;
    let mut target = TargetTriple::host();
    let mut freestanding = false;
    let mut link_static = false;
    let mut static_libstdcxx = false;
    let mut permissive = false;
    let mut gnu89_inline = false;
    let mut cxx_native_mode = crate::cpp::feature_matrix::CxxNativeMode::default();
    let mut include_paths: Vec<PathBuf> = vec![];
    let mut system_paths: Vec<PathBuf> = vec![];
    let mut quote_paths: Vec<PathBuf> = vec![];
    let mut after_paths: Vec<PathBuf> = vec![];
    let mut defines: Vec<(String, Option<String>)> = vec![];
    let mut dump_ast = false;
    let mut verbose = false;
    let mut relocatable = false;
    let mut emit_asm = false;
    let mut asm_fallback = AsmFallback::default();
    let mut preprocess_only = false;
    let mut dump_macros = false;
    let mut no_linemarkers = false;
    let mut preprocessed_input = false;
    let mut force_includes: Vec<String> = vec![];
    let mut pch_opts = crate::preproc::PchOptions::default();
    let mut syntax_only = false;
    let mut emit_module_file: Option<PathBuf> = None;
    let mut dep_file: Option<PathBuf> = None;
    let mut dep_target: Option<String> = None;
    let mut gen_dep = false;
    let mut dep_mmd_only = false;
    let mut dep_phony = false;
    let mut dep_no_compile = false;
    let mut dep_quote_target = false;
    let mut red_zone = true;
    let mut frame_pointer = false;
    let mut sse = true;
    let mut kernel_code_model = false;
    let mut auto_var_init_zero = false;
    // 三态：None = 跟语言标准走（C23 起 F.10.6.1 要求精确），Some 为显式开关。
    let mut fp_int_builtin_inexact: Option<bool> = None;
    let mut stack_protector = false;
    let mut stack_protector_strong = false;
    let mut unwind_tables = true;
    let mut function_return_thunk_extern = false;
    let mut indirect_branch_thunk_extern = false;
    let mut patchable_function_entry = None;
    let mut cf_protection = false;
    let mut debug_level: u8 = 0;
    let mut debug_line_tables_only = false;
    let mut dwarf_version: u8 = 4;
    let mut lto_enabled = false;
    let mut function_sections = false;
    let mut no_function_sections = false;
    let mut data_sections = false;
    let mut align_loops: u32 = 0;
    let mut align_jumps: u32 = 0;
    let mut align_functions: u32 = 0;
    let mut gc_sections = false;
    let mut specs: Option<String> = None;
    let mut output_format = crate::output_format::OutputFormat::default();
    let mut input_lang = InputLang::C;
    let mut as_options: Vec<String> = vec![];
    let mut m32 = false;
    let mut m16 = false;
    let mut mregparm: Option<u8> = None;
    let mut jobs: Option<usize> = None; // -j<N>: 多文件并行编译线程数
    let mut relocatable_link = false; // 仅 -r 置位；-c 只产出 .o 不进入 link.rs
    let mut output_kind = LinkerOutputKind::Executable;
    let mut built_link = false;
    let mut soname: Option<String> = None;
    let mut linker_entry: Option<String> = None;
    // 最终链接不消费 `.dcc.lto` 位码：跨 TU LTO 只在 `-r` 合并
    // (`link::inject_lto_section_from_bundle`) 里跑。没有任何 flag 置位
    // 这个开关，保留字段是为了不破坏 `Config` 的既有形状。
    let linker_lto = false;
    let mut exclude_libs: Vec<String> = Vec::new();
    let mut build_id = BuildIdStyle::None;
    let mut no_undefined_version = false;
    // 链接器扩展选项
    let mut link_opts_z: Vec<String> = Vec::new();
    let mut link_rpath: Vec<String> = Vec::new();
    let mut link_runpath: Vec<String> = Vec::new();
    let mut link_rpath_link: Vec<String> = Vec::new();
    let mut fuse_ld: Option<String> = None;
    let mut no_semantic_interposition = false;
    let mut semantic_interposition = false;
    let mut gdb_index = false;
    let mut compress_debug: Option<String> = None;
    let mut lto_partitions: Option<u32> = None;
    let mut gc_sections_root: Vec<String> = Vec::new();
    let mut link_libs: Vec<String> = Vec::new();
    let mut whole_archive_libs: Vec<String> = Vec::new();
    let mut whole_archive_inputs: Vec<PathBuf> = Vec::new();
    let mut in_whole_archive = false;
    let mut lib_search_paths: Vec<PathBuf> = Vec::new();
    // 未被建模的 -Wl,... 原样保留，host-cc 链接时透传（-Wl,-E 等）。
    let mut host_link_args: Vec<String> = Vec::new();
    let mut trapv = false;
    let mut bounds_check = false;
    let mut warn_int_conversion = false;
    // GCC 14+ 把指针↔指针的类别转换升成 permerror；默认仍发射，`-Wno-incompatible-pointer-types` 关掉。
    let mut warn_incompatible_ptr_types = true;
    let mut warn_int_truncation = false;
    let mut warn_implicit_decl = true;
    let mut warn_implicit_int = true;
    let mut warn_implicit_fallthrough = true;
    let mut warn_return_mismatch = true; // -Wreturn-mismatch 默认开启
    let mut warn_undef = false; // -Wundef 默认关闭
    let mut undef_builtins = false; // -undef 默认关闭
    let mut warn_ignored_option = true; // -Wno-ignored-option 可关闭
    let mut profile = crate::profile::ProfileConfig::default();
    let mut ipa_sra = crate::ipa_sra::IpaSraConfig::default();
    let mut offload = crate::profile::offload::OffloadConfig::default();
    let mut diag_color = crate::diagnostics::ColorPolicy::Auto;
    let mut diag_format = crate::diagnostics::FormatStyle::Github;
    let mut diag_show_template_tree = false;
    let mut bootstrap_compare: Option<PathBuf> = None;
    let mut sysroot: Option<PathBuf> = None;
    let mut vdso: Option<PathBuf> = None;
    let mut linker_script: Option<PathBuf> = None;
    let mut ftrace_mode = FtraceMode::None;
    // gcc 的 `-mfentry` 只有和 `-pg` 同时出现才真正插桩（"only useful with -pg"）；
    // 单独一条 `-mfentry` 是空操作。内核 kbuild 正靠这条语义表达「这个文件不插桩」：
    // `arch/x86/kernel/Makefile` 的 `CFLAGS_REMOVE_ftrace.o = -pg` 只摘掉 `-pg`，
    // 命令行里仍留着 `-pg` 之后的 `-mrecord-mcount -mfentry`。实测（allmodconfig）：
    // `ftrace.o` 的 .cmd 是 `-mfentry -mrecord-mcount`（无 `-pg`），普通 TU 是
    // `-pg -mfentry -mrecord-mcount`。dcc 以前见了 `-mfentry` 就插桩，于是
    // `ftrace_graph_func()` 自己也带 `call __fentry__`；一开 function_graph，
    // 入口钩子调自己 ⇒ 无界递归 ⇒ 栈溢出 + double fault（启动期 `init_trace_selftests`
    // 停在 `Testing tracer function_graph:`，两 CPU 在 int3/invalid_op/find_bug 里打转）。
    let mut ftrace_pg = false;
    let mut ftrace_mfentry = false;
    let mut record_mcount = false;
    let mut instrument_functions = false;
    let mut stack_protector_guard_reg = StackGuardReg::Fs;
    let mut stack_protector_guard_symbol: Option<String> = None;
    let mut stack_clash_protection = false;
    let mut strict_aliasing = true;
    let mut strict_overflow = true;
    // -fpic/-fPIC/-fpie/-fPIE: 见 `Config::pic` 的注释（跳表降级的唯一消费者）
    let mut pic = false;
    let mut short_wchar = false;
    let mut no_common = false;
    let mut incremental = false;
    let mut cpu_feature_overrides = crate::cpuid::CpuFeatureOverrides::default();
    let mut cli_warnings: Vec<String> = Vec::new();
    let mut file_prefix_maps: Vec<(String, String)> = Vec::new();
    let mut macro_prefix_maps: Vec<(String, String)> = Vec::new();
    let mut macro_backtrace_limit: usize = 128;
    let mut trigraphs = false;
    let mut march: Option<String> = None;
    let mut mtune: Option<String> = None;
    let mut mcpu: Option<String> = None;
    let mut arm_instruction_mode = ArmInstructionMode::default();
    let mut float_abi = FloatAbi::default();
    // 用户是否显式给了 -mfloat-abi=; 未给时据 --target triple 派生 (gnueabihf → hard)。
    let mut float_abi_explicit = false;
    // 记录 --target 原始文本: TargetTriple.abi 把 gnueabihf/gnueabi 都归入 Gnu,
    // 丢失 hf 信息, 故在此单独保留原始串以便派生硬浮点。
    let mut target_raw: Option<String> = None;
    let mut fast_math = false;
    let mut fp_contract_mode = FpContractMode::Default;
    let mut profile_parse = false;

    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        match a.as_str() {
            "-O0" => opt = 0,
            "-O" => opt = 1, // 裸 -O 等价 -O1 (与 GCC 一致)
            "-O1" => opt = 1,
            "-O2" => opt = 2,
            "-O3" => opt = 3,
            // -Og：GCC 的「调试友好」级别（O1 的一个子集，不做跨过程/激进变换）。
            // dcc 没有单独的调试优化管道，接受 -Og 并映射到 O1 —— 与 GCC 的
            // 实际强度一致；拒绝这个 flag 会让只写了 `{ dg-options "-Og" }` 的
            // 用例整份编不过（tree-ssa/ssa-copyprop-2.c）。
            "-Og" => opt = 1,
            "-Ofast" => {
                opt = 3;
                fast_math = true;
            }
            "-Os" => {
                opt = 2; // -Os 基于 O2
                size_opt = true; // 启用尺寸优化模式
            }
            "-o" => {
                i += 1;
                output = PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| CliError::new("missing arg after -o"))?,
                );
                output_explicit = true;
            }
            "-c" => {
                relocatable = true;
            }
            "-S" => {
                emit_asm = true;
            }
            // --asm-fallback=gas|error: 内联汇编编不出时的策略。
            // 未知取值直接报错, 不静默回退到默认值 —— 否则用户以为自己在用透传。
            opt if opt.starts_with("--asm-fallback=") => {
                asm_fallback =
                    AsmFallback::parse(&opt["--asm-fallback=".len()..]).map_err(|m| CliError::new(&m))?;
            }
            "-E" => {
                preprocess_only = true;
            }
            "-dM" => {
                dump_macros = true;
            }
            "-pipe" => {} // GCC -pipe: 使用管道代替临时文件，DCC 忽略
            // -j<N> / -j <N> / --jobs=<N> / --jobs <N>
            s if s.starts_with("-j") && s.len() > 2 && s[2..].parse::<usize>().is_ok() => {
                jobs = Some(s[2..].parse().unwrap());
            }
            "-j" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| CliError::new("missing arg after -j"))?;
                jobs = Some(v.parse().map_err(|_| CliError::new("invalid -j value"))?);
                i += 1;
            }
            s if s.starts_with("--jobs=") => {
                let v = &s[7..];
                jobs = Some(
                    v.parse()
                        .map_err(|_| CliError::new("invalid --jobs value"))?,
                );
            }
            "--jobs" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| CliError::new("missing arg after --jobs"))?;
                jobs = Some(
                    v.parse()
                        .map_err(|_| CliError::new("invalid --jobs value"))?,
                );
                i += 1;
            }
            "-r" => {
                relocatable = true;
                relocatable_link = true;
            } // -r: 可重定位 .o 合并
            // 内置链接器开关
            "-pie" | "-fpie" | "-fPIE" => {
                output_kind = LinkerOutputKind::PIE;
                built_link = true;
            }
            // `-shared` 只决定**产物形态**（ET_DYN 共享库），不决定用哪个链接器。
            //
            // 旧实现把它和 `-fbuiltin-linker` 绑在一起（`built_link = true`），于是
            // `dcc -fPIC -shared -o lib.so lib.c` 只能走内置链接器 —— 而内置链接器的
            // `.so` 输出没有 `.dynsym` 导出（符号名 st_name=0、无 hash 表），`dlopen`
            // 成功但 `dlsym` 一个符号也找不到，正是「链上 ⇒ 产物必须能跑」所禁的静默
            // 坏产物。现在与 gcc 同口径：`-shared` 走正常链接（宿主 ld 直驱，见
            // `driver::run_shared_link`），内置链接器仍只由 `-fbuiltin-linker` 显式选中。
            "-shared" => {
                output_kind = LinkerOutputKind::Shared;
            }
            // PIC: 只影响稠密 switch 跳表（表项是绝对地址）能不能用，见 `Config::pic`
            "-fpic" | "-fPIC" => pic = true,
            "--pie" => {
                output_kind = LinkerOutputKind::PIE;
                built_link = true;
            }
            "-flinker-output=exe" => {
                output_kind = LinkerOutputKind::Executable;
                built_link = true;
            }
            "-flinker-output=pie" => {
                output_kind = LinkerOutputKind::PIE;
                built_link = true;
            }
            "-flinker-output=so" => {
                output_kind = LinkerOutputKind::Shared;
            }
            "-fbuiltin-linker" => {
                built_link = true;
            }
            "-fno-builtin-linker" => {
                built_link = false;
            }
            "-Wl,-soname," => {
                i += 1;
                soname = Some(
                    args.get(i)
                        .ok_or_else(|| CliError::new("missing -soname arg"))?
                        .to_string(),
                );
            }
            a if a.starts_with("-Wl,-soname,") => {
                soname = Some(a["-Wl,-soname,".len()..].to_string());
            }
            "-e" => {
                i += 1;
                linker_entry = Some(
                    args.get(i)
                        .ok_or_else(|| CliError::new("missing arg after -e"))?
                        .to_string(),
                );
            }
            "-Wl,--exclude-libs," => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| CliError::new("missing --exclude-libs arg"))?
                    .to_string();
                exclude_libs.extend(v.split(',').map(String::from));
            }
            a if a.starts_with("-Wl,--exclude-libs,") => {
                let v = &a["-Wl,--exclude-libs,".len()..];
                exclude_libs.extend(v.split(',').map(String::from));
            }
            "-Wl,--build-id=sha1" => {
                build_id = BuildIdStyle::Sha1;
            }
            "-Wl,--build-id=uuid" => {
                build_id = BuildIdStyle::Uuid;
            }
            "-Wl,--build-id=md5" => {
                build_id = BuildIdStyle::Md5;
            }
            "-Wl,--build-id=none" => {
                build_id = BuildIdStyle::None;
            }
            "-Wl,--no-undefined-version" => {
                no_undefined_version = true;
            }
            // -z options: -z relro, -z now, -z max-page-size=N, etc.
            "-z" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| CliError::new("missing arg after -z"))?
                    .clone();
                link_opts_z.push(v);
            }
            // -Wl,-z,* form
            a if a.starts_with("-Wl,-z,") => {
                let v = &a[7..];
                link_opts_z.push(v.to_string());
            }
            // -rpath: 内置链接器要写进 dynamic 段，宿主 ld/cc 直驱只看
            // `host_link_args`，不同步就会出现「解析了但静默不写 DT_RUNPATH」。
            "-rpath" => {
                i += 1;
                let p = args
                    .get(i)
                    .ok_or_else(|| CliError::new("missing arg after -rpath"))?
                    .clone();
                host_link_args.push(format!("-Wl,-rpath,{p}"));
                link_rpath.push(p);
            }
            a if a.starts_with("-Wl,-rpath,") => {
                host_link_args.push(a.to_string());
                link_rpath.push(a[11..].to_string());
            }
            // -rpath-link
            "-rpath-link" => {
                i += 1;
                let p = args
                    .get(i)
                    .ok_or_else(|| CliError::new("missing arg after -rpath-link"))?
                    .clone();
                host_link_args.push(format!("-Wl,-rpath-link,{p}"));
                link_rpath_link.push(p);
            }
            a if a.starts_with("-Wl,-rpath-link,") => {
                host_link_args.push(a.to_string());
                link_rpath_link.push(a[16..].to_string());
            }
            // -runpath: GNU ld 没有独立开关，`-rpath` 在默认 new-dtags 下
            // 写的就是 DT_RUNPATH，宿主路径按它转发。
            "-runpath" => {
                i += 1;
                let p = args
                    .get(i)
                    .ok_or_else(|| CliError::new("missing arg after -runpath"))?
                    .clone();
                host_link_args.push(format!("-Wl,-rpath,{p}"));
                link_runpath.push(p);
            }
            a if a.starts_with("-Wl,-runpath,") => {
                host_link_args.push(format!("-Wl,-rpath,{}", &a[13..]));
                link_runpath.push(a[13..].to_string());
            }
            // -fuse-ld=
            a if a.starts_with("-fuse-ld=") => {
                fuse_ld = Some(a[9..].to_string());
            }
            a if a.starts_with("-Wl,-fuse-ld,") => {
                fuse_ld = Some(a[13..].to_string());
            }
            // -fno-semantic-interposition / -fsemantic-interposition
            "-fno-semantic-interposition" => {
                no_semantic_interposition = true;
            }
            "-fsemantic-interposition" => {
                semantic_interposition = true;
            }
            // --gdb-index
            "-Wl,--gdb-index" => {
                gdb_index = true;
            }
            "--gdb-index" => {
                gdb_index = true;
            }
            "--whole-archive" => {
                in_whole_archive = true;
            }
            "--no-whole-archive" => {
                in_whole_archive = false;
            }
            // --compress-debug-sections
            a if a.starts_with("-Wa,--compress-debug-sections=") => {
                compress_debug = Some(a[31..].to_string());
            }
            a if a.starts_with("-Wl,--compress-debug-sections=") => {
                compress_debug = Some(a[32..].to_string());
            }
            // -flto-partition=N / -Wl,-lto-partition=N
            a if a.starts_with("-flto-partition=") => {
                if let Ok(n) = a[16..].parse::<u32>() {
                    lto_partitions = Some(n);
                }
            }
            // -u <sym>  显式 unresolved 根符号
            "-u" => {
                i += 1;
                gc_sections_root.push(
                    args.get(i)
                        .ok_or_else(|| CliError::new("missing arg after -u"))?
                        .clone(),
                );
            }
            a if a.starts_with("-Wl,-u,") => {
                gc_sections_root.push(a[8..].to_string());
            }
            // -lxxx 转 so 名 (从 .a 库解析, 此处简化为收集库名)
            "-l" => {
                i += 1;
                let lib = args.get(i)
                        .ok_or_else(|| CliError::new("missing arg after -l"))?
                        .clone();
                if in_whole_archive {
                    whole_archive_libs.push(lib.clone());
                }
                link_libs.push(lib);
            }
            a if a.starts_with("-l") && a.len() > 2 => {
                let lib = a[2..].to_string();
                if in_whole_archive {
                    whole_archive_libs.push(lib.clone());
                }
                link_libs.push(lib);
            }
            // -L, -l, -T 等链接器选项
            "-L" => {
                i += 1;
                if let Some(p) = args.get(i) {
                    lib_search_paths.push(PathBuf::from(p));
                }
            }
            "-l" => {
                i += 1;
            } // skip -l arg (already handled above)
            "-T" => {
                i += 1;
                if let Some(path) = args.get(i) {
                    linker_script = Some(PathBuf::from(path));
                }
            }
            a if a.starts_with("-L") => {
                lib_search_paths.push(PathBuf::from(&a[2..]));
            }
            a if a.starts_with("-l") => {} // inline -l form (already handled)
            a if a.starts_with("-T") => {
                linker_script = Some(PathBuf::from(&a[2..]));
            }
            // -Wl,* : 传递给链接器的选项
            "-Wl,--whole-archive" => { in_whole_archive = true; }
            "-Wl,--no-whole-archive" => { in_whole_archive = false; }
            "-Wl,--gc-sections" => { gc_sections = true; }
            "-Wl,--no-gc-sections" => { gc_sections = false; }
            // 其余 -Wl,... 内置链接器尚未建模：原样留存，host-cc 链接路径透传，
            // 避免 `-Wl,-E`（导出动态符号）这类参数被静默吞掉。
            a if a.starts_with("-Wl,") => host_link_args.push(a.to_string()),
            // -Wp,* : 仅白名单预处理器子选项；未知项报错，避免静默丢参
            "-Wp" => return Err(CliError::new("empty -Wp option")),
            a if a.starts_with("-Wp,") => {
                let opts: Vec<&str> = a[4..].split(',').collect();
                if opts.is_empty() || opts.iter().any(|option| option.is_empty()) {
                    return Err(CliError::new("empty -Wp option"));
                }
                let mut j = 0;
                while j < opts.len() {
                    let option = opts[j];
                    match option {
                        "-M" => {
                            gen_dep = true;
                            dep_mmd_only = false;
                            dep_no_compile = true;
                        }
                        "-MM" => {
                            gen_dep = true;
                            dep_mmd_only = true;
                            dep_no_compile = true;
                        }
                        "-MD" => {
                            gen_dep = true;
                            dep_mmd_only = false;
                            if j + 1 < opts.len() && !opts[j + 1].starts_with('-') {
                                j += 1;
                                dep_file = Some(PathBuf::from(opts[j]));
                            }
                        }
                        "-MMD" => {
                            gen_dep = true;
                            dep_mmd_only = true;
                            if j + 1 < opts.len() && !opts[j + 1].starts_with('-') {
                                j += 1;
                                dep_file = Some(PathBuf::from(opts[j]));
                            }
                        }
                        "-MF" => {
                            j += 1;
                            let value = opts
                                .get(j)
                                .ok_or_else(|| CliError::new("missing arg after -Wp,-MF"))?;
                            dep_file = Some(PathBuf::from(value));
                        }
                        "-MT" => {
                            j += 1;
                            let value = opts
                                .get(j)
                                .ok_or_else(|| CliError::new("missing arg after -Wp,-MT"))?;
                            dep_target = Some((*value).to_string());
                            dep_quote_target = false;
                        }
                        "-MQ" => {
                            j += 1;
                            let value = opts
                                .get(j)
                                .ok_or_else(|| CliError::new("missing arg after -Wp,-MQ"))?;
                            dep_target = Some((*value).to_string());
                            dep_quote_target = true;
                        }
                        "-MP" => {
                            dep_phony = true;
                        }
                        "-D" => {
                            j += 1;
                            let def = opts
                                .get(j)
                                .ok_or_else(|| CliError::new("missing arg after -Wp,-D"))?;
                            if let Some(eq) = def.find('=') {
                                defines
                                    .push((def[..eq].to_string(), Some(def[eq + 1..].to_string())));
                            } else {
                                defines.push(((*def).to_string(), Some("1".to_string())));
                            }
                        }
                        option if option.starts_with("-D") && option.len() > 2 => {
                            let def = &option[2..];
                            if let Some(eq) = def.find('=') {
                                defines
                                    .push((def[..eq].to_string(), Some(def[eq + 1..].to_string())));
                            } else {
                                defines.push((def.to_string(), Some("1".to_string())));
                            }
                        }
                        "-I" => {
                            j += 1;
                            let path = opts
                                .get(j)
                                .ok_or_else(|| CliError::new("missing arg after -Wp,-I"))?;
                            include_paths.push(PathBuf::from(path));
                        }
                        option if option.starts_with("-I") && option.len() > 2 => {
                            include_paths.push(PathBuf::from(&option[2..]));
                        }
                        "-include" => {
                            j += 1;
                            let file = opts
                                .get(j)
                                .ok_or_else(|| CliError::new("missing arg after -Wp,-include"))?;
                            force_includes.push((*file).to_string());
                        }
                        option if option.starts_with("-include") && option.len() > 8 => {
                            force_includes.push(option[8..].to_string());
                        }
                        "-isystem" => {
                            j += 1;
                            let path = opts
                                .get(j)
                                .ok_or_else(|| CliError::new("missing arg after -Wp,-isystem"))?;
                            system_paths.push(PathBuf::from(path));
                        }
                        option if option.starts_with("-isystem") && option.len() > 8 => {
                            system_paths.push(PathBuf::from(&option[8..]));
                        }
                        "-iquote" => {
                            j += 1;
                            let path = opts
                                .get(j)
                                .ok_or_else(|| CliError::new("missing arg after -Wp,-iquote"))?;
                            quote_paths.push(PathBuf::from(path));
                        }
                        option if option.starts_with("-iquote") && option.len() > 7 => {
                            quote_paths.push(PathBuf::from(&option[7..]));
                        }
                        "-idirafter" => {
                            j += 1;
                            let path = opts
                                .get(j)
                                .ok_or_else(|| CliError::new("missing arg after -Wp,-idirafter"))?;
                            after_paths.push(PathBuf::from(path));
                        }
                        option if option.starts_with("-idirafter") && option.len() > 10 => {
                            after_paths.push(PathBuf::from(&option[10..]));
                        }
                        "-U" => {
                            j += 1;
                            let name = opts
                                .get(j)
                                .ok_or_else(|| CliError::new("missing arg after -Wp,-U"))?;
                            defines.push((
                                (*name).to_string(),
                                Some(crate::preproc::DCC_UNDEF_SENTINEL.to_string()),
                            ));
                        }
                        option if option.starts_with("-U") && option.len() > 2 => {
                            defines.push((
                                option[2..].to_string(),
                                Some(crate::preproc::DCC_UNDEF_SENTINEL.to_string()),
                            ));
                        }
                        "-P" => no_linemarkers = true,
                        "-C" | "-nostdinc" => {}
                        option => {
                            return Err(CliError::new(&format!(
                                "unsupported preprocessor option in -Wp: {}",
                                option
                            )));
                        }
                    }
                    j += 1;
                }
            }
            "-g" => debug_level = 2,
            "-g0" => debug_level = 0,
            "-g1" => debug_level = 1,
            "-g2" => debug_level = 2,
            "-g3" => debug_level = 3,
            // `-gmlt` (clang): 只发最小行号表。
            //
            // **不能**等同 `-g`：内核 `scripts/Makefile.autofdo` 在
            // `CONFIG_AUTOFDO_CLANG` 下递这条，语义是「line-tables-only」。按全量
            // DWARF 接的话，kernel TU 里几千个结构体全部递归展开成类型 DIE，
            // `init/main.c` 实测峰值 15.5 GB（被 OOM 杀），而它只是被 `-gmlt` 一句话
            // 引进来的。同时保留 `debug_level = 2`：行号表与 CFI 都要照发。
            "-gmlt" | "-gline-tables-only" => {
                debug_level = 2;
                debug_line_tables_only = true;
            }
            // `-ggdbN`：gcc 的语义是「调试级别 N，另加 gdb 扩展」，级别是有效信息，
            // 扩展部分对本后端无意义。内核宿主工具那套（tools/build 与 objtool 的
            // HOSTCFLAGS）写的是 `-ggdb3`，以前只列了 `-g`/`-g0..3`/`-gdwarf-[45]`，
            // 于是 `-ggdb3` 直接报 unknown flag，宿主工具一步都编不动。
            "-ggdb" => debug_level = 2,
            "-ggdb0" => debug_level = 0,
            "-ggdb1" => debug_level = 1,
            "-ggdb2" => debug_level = 2,
            "-ggdb3" => debug_level = 3,
            "-gdwarf-4" => {
                debug_level = 2;
                dwarf_version = 4;
            }
            "-gdwarf-5" => {
                debug_level = 2;
                dwarf_version = 5;
            }
            "-flto" => lto_enabled = true,
            a if a.starts_with("-flto=") => lto_enabled = true,
            "-ffunction-sections" => function_sections = true,
            "-fno-function-sections" => no_function_sections = true,
            // Data sections for gc-sections
            "-fdata-sections" => data_sections = true,
            "-fno-data-sections" => data_sections = false,
            // Specs file for Newlib-nano
            a if a.starts_with("-specs=") => {
                specs = Some(a["-specs=".len()..].to_string());
            }
            // Output format for bare-metal targets
            a if a.starts_with("--output-format=") => {
                let fmt = &a["--output-format=".len()..];
                output_format = match fmt {
                    "elf" => crate::output_format::OutputFormat::Elf,
                    "binary" | "bin" => crate::output_format::OutputFormat::Binary,
                    "ihex" | "hex" => crate::output_format::OutputFormat::IntelHex,
                    _ => {
                        return Err(CliError::new(&format!(
                            "unknown output format '{}': expected elf, binary, or ihex",
                            fmt
                        )));
                    }
                };
            }
            a if a.starts_with("-fsanitize") => {}
            // clang 后端的私有开关：`-mllvm <arg>` / `--mllvm=<arg>`。
            //
            // 本编译器没有 LLVM 后端，但把这两形当未知旗标硬错会让调用方**无法**表达
            // “这个参数对你无意义” —— 内核 `scripts/Makefile.kasan` 的 `cc-param`
            // （`cc-option` 包着 `-mllvm -$(1)`）就在 `CONFIG_CC_IS_CLANG` 下走这条，
            // 探针拿到的回答决定了后面整条 KASAN 参数链的形态。分开写的形必须吃掉
            // 下一个 argv，否则那个值会掉进 inputs、被当源文件。
            "-mllvm" => {
                i += 1;
            }
            a if a.starts_with("--mllvm=") => {}
            // gcc 的调优旋钮 `--param name=value`（两参数形）/ `--param=name=value`（单参数形）。
            //
            // dcc 没有与之对应的实现，但这族参数**不能**当未知旗标硬错：内核有两处
            // `cc-option` 探针靠它取答案——`Makefile` 的
            // `--param=allow-store-data-races=0`，以及 `scripts/Makefile.kcsan` 的
            // `cc-param = --param $(1)`。硬错等于让探针替 dcc 回答「不支持」，参数被
            // 静默丢掉且无从察觉；两参数形更糟：`name=value` 会掉进 inputs 被当源文件。
            // 收下并忽略（值的语义是优化强度，不影响代码正确性）。
            "--param" => {
                i += 1;
            }
            a if a.starts_with("--param=") => {}
            // clang cc1 风格的 KASAN 参数（不带 `-f`/`-mllvm` 前缀）。
            //
            // `scripts/Makefile.kasan` 的 `cc-param` 在 `CONFIG_CC_IS_CLANG` 下递过来
            // 就是这一族裸旗标（`-asan-stack=0`、`-asan-globals=1`、
            // `-asan-instrumentation-with-call-threshold=10000` …）。dcc 预定义
            // `__clang__`，内核据此走 clang 分支，所以这一族**必然**出现；以前它们
            // 落到 `unknown flag` 硬错，任何一个开 KASAN 的 TU 都编不动。
            //
            // 只登记对本后端有实际含义的两条，其余（`-asan-stack`/`-asan-globals`/
            // `-asan-instrument-allocas`）在 dcc 里没有对应实现，收下即可。
            "-fasan-shadow-offset=0xdffffc0000000000" => {}
            a if a.starts_with("-fasan-shadow-offset=") => {}
            a if a.starts_with("-asan-") => {}
            "-ftrapv" => trapv = true,
            "-fno-trapv" => trapv = false,
            "-fbounds-check" => bounds_check = true,
            "-fbounds-safety" => bounds_check = true,
            "-fno-bounds-check" => bounds_check = false,
            "-Wint-conversion" => warn_int_conversion = true,
            "-Wno-int-conversion" => warn_int_conversion = false,
            "-Wincompatible-pointer-types" => warn_incompatible_ptr_types = true,
            "-Wno-incompatible-pointer-types" => warn_incompatible_ptr_types = false,
            "-Wint-truncation" => warn_int_truncation = true,
            "-Wno-int-truncation" => warn_int_truncation = false,
            "-Wimplicit-declaration" | "-Wimplicit-function-declaration" => {
                warn_implicit_decl = true
            }
            "-Wno-implicit-declaration" | "-Wno-implicit-function-declaration" => {
                warn_implicit_decl = false
            }
            // 🔴 implicit-int 那一族的开关：GCC 在 C99+ 默认把它交成 error（14+），
            // 但 `-Wno-implicit-int` 能关成**零句**（实测宿主 gcc 13.3.0：
            // `-std=gnu11`/`-std=c11` 两档加 `-Wno-implicit-int` 都无输出、`rc=0`）。
            "-Wimplicit-int" => warn_implicit_int = true,
            "-Wno-implicit-int" => warn_implicit_int = false,
            "-Wimplicit-fallthrough" => warn_implicit_fallthrough = true,
            "-Wno-implicit-fallthrough" => warn_implicit_fallthrough = false,
            // -Wreturn-mismatch: return 值与返回类型不匹配（gcc.dg/pr55976-2.c
            // 用 -Wno-return-mismatch 验证可关闭）。
            "-Wreturn-mismatch" => warn_return_mismatch = true,
            "-Wno-return-mismatch" => warn_return_mismatch = false,
            // -Wundef: #if 中未定义标识符警告
            "-Wundef" => warn_undef = true,
            "-Wno-undef" => warn_undef = false,
            // -undef: 关掉全部预定义宏（标准 __STDC* 除外）。内核 dtc 的
            // `dtc_cpp_flags` 固定带它，用来避免 dts 预处理看见编译器的
            // 系统宏。
            "-undef" => undef_builtins = true,
            // -Wignored-option: 控制未知 -f*/-m* 选项的警告
            "-Wno-ignored-option" => warn_ignored_option = false,
            // PGO / GCOV / AutoFDO / LBR / MemProf
            "-fprofile-generate" => {
                profile.pgo_generate = Some(std::path::PathBuf::from("."));
                if let Some(next) = args.get(i + 1) {
                    if !next.starts_with('-') && next != &args[i] {
                        profile.pgo_generate = Some(std::path::PathBuf::from(next));
                        i += 1;
                    }
                }
            }
            "-fprofile-instr-generate" => {
                profile.pgo_generate = Some(std::path::PathBuf::from("."));
                if let Some(next) = args.get(i + 1) {
                    if !next.starts_with('-') {
                        profile.pgo_generate = Some(std::path::PathBuf::from(next));
                        i += 1;
                    }
                }
            }
            "-fprofile-use" | "-fprofile-instr-use" => {
                if let Some(next) = args.get(i + 1) {
                    profile.pgo_use = Some(std::path::PathBuf::from(next));
                    i += 1;
                } else {
                    return Err(CliError::new(&format!("{a}: missing profile data path")));
                }
            }
            "-fauto-profile" => {
                if let Some(next) = args.get(i + 1) {
                    profile.auto_profile = Some(std::path::PathBuf::from(next));
                    i += 1;
                } else {
                    return Err(CliError::new("-fauto-profile: missing file"));
                }
            }
            "-fprofile-sample-use" => {
                if let Some(next) = args.get(i + 1) {
                    profile.sample_use = Some(std::path::PathBuf::from(next));
                    i += 1;
                } else {
                    return Err(CliError::new("-fprofile-sample-use: missing file"));
                }
            }
            "-flbr-profile" => {
                if let Some(next) = args.get(i + 1) {
                    profile.lbr_profile = Some(std::path::PathBuf::from(next));
                    i += 1;
                } else {
                    return Err(CliError::new("-flbr-profile: missing file"));
                }
            }
            "-ftest-coverage" => {
                profile.gcov = true;
                profile.profile_arcs = true;
            }
            "-fno-test-coverage" => {
                profile.gcov = false;
            }
            "-fprofile-arcs" => {
                profile.profile_arcs = true;
            }
            "-fno-profile-arcs" => {
                profile.profile_arcs = false;
            }
            "-fbranch-probabilities" => { /* 兼容 GCC: 默认与 -fprofile-use 配对使用 */ }
            "-fprofile-values" => {
                profile.value_sampling = true;
            }
            "-fno-profile-values" => {
                profile.value_sampling = false;
            }
            "-fprofile-list" => {
                if let Some(next) = args.get(i + 1) {
                    if !next.starts_with('-') {
                        profile.profile_list = Some(std::path::PathBuf::from(next));
                        i += 1;
                    } else {
                        profile.profile_list =
                            Some(std::path::PathBuf::from("dcc.profile-list.txt"));
                    }
                } else {
                    profile.profile_list = Some(std::path::PathBuf::from("dcc.profile-list.txt"));
                }
            }
            "-ftopdownmetrics" => {
                profile.topdown_metrics = true;
            }
            "-fno-topdownmetrics" => {
                profile.topdown_metrics = false;
            }
            "-frecord-profile" => {
                if let Some(next) = args.get(i + 1) {
                    profile.perf_record = Some(std::path::PathBuf::from(next));
                    i += 1;
                } else {
                    return Err(CliError::new("-frecord-profile: missing dir"));
                }
            }
            // MemProf
            "-fmemory-profile" | "-fmemprof" => {
                profile.memprof = true;
            }
            "-fno-memory-profile" | "-fno-memprof" => {
                profile.memprof = false;
            }
            "-fmemory-profile-use" => {
                if let Some(next) = args.get(i + 1) {
                    profile.memprof_use = Some(std::path::PathBuf::from(next));
                    i += 1;
                } else {
                    return Err(CliError::new("-fmemory-profile-use: missing file"));
                }
            }
            // PGO 集成
            "-fprofile-pgo-inline" => profile.pgo_inline = true,
            "-fno-profile-pgo-inline" => profile.pgo_inline = false,
            "-fprofile-pgo-ipa-sra" => profile.pgo_ipa_sra = true,
            "-fno-profile-pgo-ipa-sra" => profile.pgo_ipa_sra = false,
            // Offloading
            "-fopenmp" => {
                offload.openmp = true;
                offload.enabled = true;
            }
            a if a.starts_with("-fopenmp=") => {
                // -fopenmp=simd | libomp | libgomp | llvm
                let v = &a["-fopenmp=".len()..];
                if v == "simd" {
                    offload.openmp_simd = true;
                } else if matches!(v, "libomp" | "libgomp" | "llvm") {
                    offload.openmp_library = Some(v.to_string());
                } else {
                    return Err(CliError::new(&format!(
                        "unknown -fopenmp= value '{}' (expected simd/libomp/libgomp/llvm)",
                        v
                    )));
                }
                offload.openmp = true;
                offload.enabled = true;
            }
            "-fno-openmp" => {
                offload.openmp = false;
                offload.openmp_simd = false;
                offload.openmp_library = None;
                offload.enabled = offload.any();
            }
            "-fcuda" => {
                offload.cuda = true;
                offload.enabled = true;
            }
            "-fno-cuda" => {
                offload.cuda = false;
                offload.enabled = offload.any();
            }
            "-fhip" | "-fcuda-hip" => {
                offload.hip = true;
                offload.enabled = true;
            }
            "-fno-hip" => {
                offload.hip = false;
                offload.enabled = offload.any();
            }
            a if a.starts_with("-fopenmp-targets=") => {
                // -fopenmp-targets=triple1,triple2 (GCC 风格)
                let list = &a["-fopenmp-targets=".len()..];
                offload.target_triples = split_offload_list(list);
                offload.enabled = true;
            }
            "-fopenmp-targets" => {
                if let Some(next) = args.get(i + 1) {
                    offload.target_triples = split_offload_list(next);
                    offload.enabled = true;
                    i += 1;
                } else {
                    return Err(CliError::new("-fopenmp-targets: missing triple list"));
                }
            }
            a if a.starts_with("--offload-arch=") => {
                // --offload-arch=sm_80 (LLVM 风格, 可重复)
                offload
                    .target_archs
                    .push(a["--offload-arch=".len()..].to_string());
                offload.enabled = true;
            }
            "--offload-arch" => {
                if let Some(next) = args.get(i + 1) {
                    offload.target_archs.push(next.clone());
                    offload.enabled = true;
                    i += 1;
                } else {
                    return Err(CliError::new("--offload-arch: missing arch"));
                }
            }
            a if a.starts_with("-foffload-arch=") => {
                // -foffload-arch=sm_80 (GCC 风格)
                offload
                    .target_archs
                    .push(a["-foffload-arch=".len()..].to_string());
                offload.enabled = true;
            }
            "-foffload-arch" => {
                if let Some(next) = args.get(i + 1) {
                    offload.target_archs.push(next.clone());
                    offload.enabled = true;
                    i += 1;
                } else {
                    return Err(CliError::new("-foffload-arch: missing arch"));
                }
            }
            // 诊断格式 (-fdiagnostics-*)
            // (具体解析见下方 `a if a.starts_with("-fdiagnostics-color=")` 块)
            a if a.starts_with("-fdiagnostics-color=") => {
                let v = &a["-fdiagnostics-color=".len()..];
                diag_color =
                    crate::diagnostics::ColorPolicy::from_arg(v).map_err(|e| CliError::new(&e))?;
            }
            a if a.starts_with("-fdiagnostics-format=") => {
                let v = &a["-fdiagnostics-format=".len()..];
                diag_format =
                    crate::diagnostics::FormatStyle::from_arg(v).map_err(|e| CliError::new(&e))?;
            }
            "-fdiagnostics-show-template-tree" => diag_show_template_tree = true,
            "-fno-diagnostics-show-template-tree" => diag_show_template_tree = false,
            a if a.starts_with("--bootstrap-compare=") => {
                bootstrap_compare = Some(PathBuf::from(&a["--bootstrap-compare=".len()..]));
            }
            a if a.starts_with("--sysroot=") => {
                sysroot = Some(PathBuf::from(&a["--sysroot=".len()..]));
            }
            a if a.starts_with("-Wl,--sysroot=") => {
                sysroot = Some(PathBuf::from(&a["-Wl,--sysroot=".len()..]));
            }
            // --vdso=<path>: vDSO ELF 文件路径
            a if a.starts_with("--vdso=") => {
                vdso = Some(PathBuf::from(&a["--vdso=".len()..]));
            }
            a if a.starts_with("-Wl,--vdso=") => {
                vdso = Some(PathBuf::from(&a["-Wl,--vdso=".len()..]));
            }
            "-x" => {
                i += 1;
                let lang = args
                    .get(i)
                    .ok_or_else(|| CliError::new("missing arg after -x"))?;
                input_lang = input_lang_from_name(lang)?;
            },
            // GCC 允许 `-x` 与语言名紧贴：`-xc` / `-xc++` / `-xassembler`。
            // tools/objtool 的 xxhash 探针就是 `-xc -`（把 stdin 当 C 编译），旧实现
            // 只认分开写，探针报「unknown flag: -xc」后被 `2>/dev/null` 吃掉，能力
            // 被静默答成「不支持」（BUILD_KLP 因此丢掉）。
            a if a.starts_with("-x") && a.len() > 2 => {
                input_lang = input_lang_from_name(&a[2..])?;
            },
            "--target" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::new("missing arg after --target"))?;
                target = TargetTriple::parse(raw).map_err(|e| CliError::new(&e))?;
                target_raw = Some(raw.clone());
            }
            a if a.starts_with("--target=") => {
                let raw = &a["--target=".len()..];
                target = TargetTriple::parse(raw).map_err(|e| CliError::new(&e))?;
                target_raw = Some(raw.to_string());
            }
            "-std=c89" => std = StdMode::C89,
            "-std=c90" => std = StdMode::C89, // c90 = c89 别名
            "-std=iso9899:1990" => std = StdMode::C89,
            "-std=c99" => std = StdMode::C99,
            "-std=c9x" => std = StdMode::C99, // c9x = c99 别名
            "-std=iso9899:1999" => std = StdMode::C99,
            "-std=c11" => std = StdMode::C11,
            "-std=c1x" => std = StdMode::C11, // c1x = c11 别名
            "-std=iso9899:2011" => std = StdMode::C11,
            "-std=c17" => std = StdMode::C17,
            "-std=c18" => std = StdMode::C17, // c18 = c17 别名
            "-std=iso9899:2017" => std = StdMode::C17,
            "-std=c23" => std = StdMode::C23,
            "-std=c2x" => std = StdMode::C23, // c2x = c23 别名
            // GCC 14 起用 c2y 称呼下一个标准（草案，C23 超集）。独立成档：
            // 语法基线同 C23，`__STDC_VERSION__`/`as_str()` 单独取值，将来
            // 草案专属语法有地方挂。语义面暂时与 C23 相同。
            "-std=c2y" => std = StdMode::C2Y,
            "-std=iso9899:2024" => std = StdMode::C23,
            "-std=gnu89" => std = StdMode::Gnu89,
            "-std=gnu90" => std = StdMode::Gnu89, // gnu90 = gnu89 别名
            "-std=gnu99" => std = StdMode::Gnu99,
            "-std=gnu11" => std = StdMode::Gnu11,
            "-std=gnu17" => std = StdMode::Gnu17,
            "-std=gnu18" => std = StdMode::Gnu17, // gnu18 = gnu17 别名
            "-std=gnu23" => std = StdMode::Gnu23,
            "-std=gnu2x" => std = StdMode::Gnu23, // gnu2x = gnu23 别名
            "-std=gnu2y" => std = StdMode::GnuC2Y, // GNU 变体，语义同 C2Y
            // C++ 标准模式
            // `-std=c++98`（内核 `usr/include/Makefile` 的 UAPI 头 C++ 兼容性
            // 自检）没有更老的 C++ 模式可用，按 C++11 解析：C++98 语料在
            // C++11 下仍然成立，反过来不成立，但对头文件自检而言是安全的超集。
            "-std=c++98" | "-std=c++03" => std = StdMode::Cpp11,
            "-std=c++11" | "-std=c++0x" => std = StdMode::Cpp11,
            "-std=c++14" | "-std=c++1y" => std = StdMode::Cpp14,
            "-std=c++17" | "-std=c++1z" => std = StdMode::Cpp17,
            "-std=c++20" | "-std=c++2a" => std = StdMode::Cpp20,
            "-std=c++23" | "-std=c++2b" => std = StdMode::Cpp23,
            "-std=gnu++11" | "-std=gnu++0x" => std = StdMode::GnuCpp11,
            "-std=gnu++14" | "-std=gnu++1y" => std = StdMode::GnuCpp14,
            "-std=gnu++17" | "-std=gnu++1z" => std = StdMode::GnuCpp17,
            "-std=gnu++20" | "-std=gnu++2a" => std = StdMode::GnuCpp20,
            "-std=gnu++23" | "-std=gnu++2b" => std = StdMode::GnuCpp23,
            "-ffreestanding" => freestanding = true,
            "-fpermissive" => permissive = true,
            "-fgnu89-inline" => gnu89_inline = true,
            "--cxx-native" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| CliError::new("missing value after --cxx-native"))?;
                cxx_native_mode = value.parse().map_err(|e: String| CliError::new(&e))?;
            }
            a if a.starts_with("--cxx-native=") => {
                let value = &a["--cxx-native=".len()..];
                cxx_native_mode = value.parse().map_err(|e: String| CliError::new(&e))?;
            }
            "-I" => {
                i += 1;
                include_paths.push(PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| CliError::new("missing arg after -I"))?,
                ));
            }
            a if a.starts_with("-I") => {
                include_paths.push(PathBuf::from(&a[2..]));
            }
            "-D" => {
                i += 1;
                let def = args
                    .get(i)
                    .ok_or_else(|| CliError::new("missing arg after -D"))?;
                if let Some(eq) = def.find('=') {
                    defines.push((def[..eq].to_string(), Some(def[eq + 1..].to_string())));
                } else {
                    defines.push((def.clone(), Some("1".to_string())));
                }
            }
            a if a.starts_with("-D") => {
                let def = &a[2..];
                if let Some(eq) = def.find('=') {
                    defines.push((def[..eq].to_string(), Some(def[eq + 1..].to_string())));
                } else {
                    defines.push((def.to_string(), Some("1".to_string())));
                }
            }
            "-fno-builtin" => {}
            "-fsyntax-only" => {
                syntax_only = true;
            }
            "--profile-parse" | "-fprofile-parse" => {
                profile_parse = true;
            }
            // -Wa,* : 传递给汇编器的选项
            a if a.starts_with("-Wa,") => {
                let as_opts = &a[4..];
                as_options.push(as_opts.to_string());
                // 特殊处理 -Wa,--version : 调用系统汇编器并输出版本信息
                if as_opts.contains("--version") {
                    if let Ok(out) = std::process::Command::new("as").arg("--version").output() {
                        let stdout = String::from_utf8_lossy(&out.stdout);
                        print!("{}", stdout);
                    } else {
                        // 回退: 假装是 GNU as
                        println!("GNU assembler 2.38");
                    }
                    std::process::exit(0);
                }
                // 其他 -Wa, 选项暂时忽略
            }
            "-mno-red-zone" => red_zone = false,
            "-mred-zone" => red_zone = true,
            "-fno-omit-frame-pointer" => frame_pointer = true,
            "-fomit-frame-pointer" => frame_pointer = false,
            "-mno-sse" | "-mno-sse2" => sse = false,
            "-msse" | "-msse2" => sse = true,
            // CPU 指令集特性显式控制
            "-mavx" => cpu_feature_overrides.avx = Some(true),
            "-mno-avx" => cpu_feature_overrides.avx = Some(false),
            "-mavx2" => {
                cpu_feature_overrides.avx = Some(true);
                cpu_feature_overrides.avx2 = Some(true);
            }
            "-mno-avx2" => cpu_feature_overrides.avx2 = Some(false),
            "-mavx512f" => {
                cpu_feature_overrides.avx = Some(true);
                cpu_feature_overrides.avx512f = Some(true);
            }
            "-mno-avx512f" => cpu_feature_overrides.avx512f = Some(false),
            "-mavx512bw" => {
                cpu_feature_overrides.avx = Some(true);
                cpu_feature_overrides.avx512f = Some(true);
                cpu_feature_overrides.avx512bw = Some(true);
            }
            "-mno-avx512bw" => cpu_feature_overrides.avx512bw = Some(false),
            "-mavx512vl" => {
                cpu_feature_overrides.avx = Some(true);
                cpu_feature_overrides.avx512f = Some(true);
                cpu_feature_overrides.avx512vl = Some(true);
            }
            "-mno-avx512vl" => cpu_feature_overrides.avx512vl = Some(false),
            "-mavx512dq" => {
                cpu_feature_overrides.avx = Some(true);
                cpu_feature_overrides.avx512f = Some(true);
                cpu_feature_overrides.avx512dq = Some(true);
            }
            "-mno-avx512dq" => cpu_feature_overrides.avx512dq = Some(false),
            "-mfma" => {
                cpu_feature_overrides.avx = Some(true);
                cpu_feature_overrides.fma = Some(true);
            }
            "-mno-fma" => cpu_feature_overrides.fma = Some(false),
            "-mbmi" => cpu_feature_overrides.bmi1 = Some(true),
            "-mno-bmi" => cpu_feature_overrides.bmi1 = Some(false),
            "-mbmi2" => cpu_feature_overrides.bmi2 = Some(true),
            "-mno-bmi2" => cpu_feature_overrides.bmi2 = Some(false),
            "-mcet" | "-mcet-ss" => cpu_feature_overrides.cet_ss = Some(true),
            "-mno-cet" | "-mno-cet-ss" => cpu_feature_overrides.cet_ss = Some(false),
            "-mcet-ibt" => cpu_feature_overrides.cet_ibt = Some(true),
            "-mno-cet-ibt" => cpu_feature_overrides.cet_ibt = Some(false),
            "-mavxvnni" => {
                cpu_feature_overrides.avx = Some(true);
                cpu_feature_overrides.avx_vnni = Some(true);
            }
            "-mno-avxvnni" => cpu_feature_overrides.avx_vnni = Some(false),
            "-mavx10.1-256" => {
                cpu_feature_overrides.avx = Some(true);
                cpu_feature_overrides.avx2 = Some(true);
                cpu_feature_overrides.avx10_1 = Some(true);
            }
            "-mno-avx10.1-256" => {
                cpu_feature_overrides.avx10_1 = Some(false);
                cpu_feature_overrides.avx10_512 = Some(false);
            }
            "-mavx10.1-512" => {
                cpu_feature_overrides.avx = Some(true);
                cpu_feature_overrides.avx512f = Some(true);
                cpu_feature_overrides.avx10_1 = Some(true);
                cpu_feature_overrides.avx10_512 = Some(true);
            }
            "-mno-avx10.1-512" => {
                cpu_feature_overrides.avx10_512 = Some(false);
            }
            "-mapx" => cpu_feature_overrides.apx_f = Some(true),
            "-mno-apx" => cpu_feature_overrides.apx_f = Some(false),
            "-mcmodel=kernel" => kernel_code_model = true,
            "-ftrivial-auto-var-init=zero" => auto_var_init_zero = true,
            "-fno-fp-int-builtin-inexact" => fp_int_builtin_inexact = Some(false),
            "-ffp-int-builtin-inexact" => fp_int_builtin_inexact = Some(true),
            "-fstack-protector" | "-fstack-protector-all" => {
                stack_protector = true;
                stack_protector_strong = false;
            }
            // strong 不是「更强的 all」：GCC 对它的定义是
            // 「basic 的判据 + 数组局部 + 取局部地址」，没有脆弱对象的函数
            // （例如 `native_write_cr4()` 这种只有标量的早启动代码）根本不插桩。
            "-fstack-protector-strong" => {
                stack_protector = true;
                stack_protector_strong = true;
            }
            "-fno-stack-protector" => {
                stack_protector = false;
                stack_protector_strong = false;
            }
            a if a.starts_with("-ffile-prefix-map=") => {
                let mapping = &a["-ffile-prefix-map=".len()..];
                if let Some(eq_pos) = mapping.find('=') {
                    let old = mapping[..eq_pos].to_string();
                    let new = mapping[eq_pos + 1..].to_string();
                    file_prefix_maps.push((old, new));
                }
            }
            a if a.starts_with("-fmacro-prefix-map=") => {
                let mapping = &a["-fmacro-prefix-map=".len()..];
                if let Some(eq_pos) = mapping.find('=') {
                    let old = mapping[..eq_pos].to_string();
                    let new = mapping[eq_pos + 1..].to_string();
                    macro_prefix_maps.push((old, new));
                }
            }
            a if a.starts_with("-fmacro-backtrace-limit=") => {
                let val = &a["-fmacro-backtrace-limit=".len()..];
                if let Ok(n) = val.parse::<usize>() {
                    macro_backtrace_limit = n;
                }
            }
            // Linux 内核编译常用的 GCC flags - 忽略但接受
            // `-fno-pic` 不在此列：它的语义是「不要用绝对地址表」，归 `pic` 管。
            "-fno-pic" | "-fno-PIC" | "-fno-pie" | "-fno-PIE" => pic = false,
            "-fno-delete-null-pointer-checks"
            | "-fno-merge-all-constants"
            | "-fno-omit-frame-pointer"
            | "-fno-reorder-blocks"
            | "-fno-reorder-blocks-and-partition"
            | "-fno-stack-clash-protection"
            | "-fno-ssa-backprop"
            | "-fno-var-tracking"
            | "-fno-var-tracking-assignments"
            | "-fno-sched-interblock"
            | "-fno-sched-spec"
            | "-fno-schedule-insns"
            | "-fno-schedule-insns2"
            | "-fno-store-merging"
            | "-fno-thread-jumps"
            | "-fno-tree-loop-vectorize"
            | "-fno-tree-slp-vectorize"
            | "-fno-unroll-loops"
            | "-fno-peel-loops"
            | "-fno-gcse"
            | "-fno-crossjumping"
            | "-fno-aggressive-loop-optimizations"
            | "-fno-ipa-cp"
            | "-fno-ipa-icf"
            | "-fno-lto"
            | "-fno-eliminate-unused-debug-types"
            | "-fno-eliminate-unused-debug-symbols"
            | "-fno-builtin-wcslen"
            // GCC 内核扩展选项 - 接受但忽略 (Linux 内核 Makefile 常用)
            | "-funsigned-char"
            | "-fsigned-char"
            | "-fno-PIE"
            | "-fms-anonymous-structs"
            | "-fno-jump-tables"
            | "-fno-allow-store-data-races"
            | "-fno-stack-check"
            | "-fno-data-sections"
            | "-fno-function-sections"
            | "-foptimize-sibling-calls"
            | "-fconserve-stack"
            | "-fverbose-asm"
            | "-fno-plt"
            | "-ftrampolines"
            | "-fno-trampolines"
            | "-mno-mmx"
            | "-mno-80387"
            | "-mno-fp-ret-in-387"
            | "-mno-3dnow"
            | "-mno-3dnowa"
            | "-nostdinc"
            | "-nostdlib"
            | "-nodefaultlibs"
            => {}
            // `-static` is not a no-op: `host_ld` uses it to drop the dynamic
            // linker and select `libc.a`.
            "-static" => link_static = true,
            // D318: accept the GCC build system's runtime-library switches so
            // autoconf link probes can run while dcc ships no libstdc++/libgcc.
            "-shared"
            | "-pie"
            | "-no-pie"
            | "-pthread"
            | "-static-libgcc"
            | "-shared-libgcc"
            | "-rdynamic" => {}
            // `-static-libstdc++` 不是 no-op: 纯 `.o` 链接没有扩展名可判语言,
            // 它是「这次链接需要 C++ 运行时」的唯一信号 (GCC 的 builder 一律带它)。
            "-static-libstdc++" => static_libstdcxx = true,
            // `-save-temps[=obj|cwd]` has no dcc effect but appears in gcc.dg
            // `dg-options`; accept it instead of failing the compile stage.
            "-save-temps" | "-save-temps=obj" | "-save-temps=cwd" => {}
            // The kernel userprogs build passes `--ld-path=ld`; dcc already
            // drives the host linker from `DCC_LD`.
            a if a.starts_with("--ld-path=") => {}
            // ftrace instrumentation flags
            //
            // gcc 语义：`-mfentry` 只在 `-pg` 同时给出时才插桩；单独 `-mfentry` 既不发
            // `call __fentry__`、也不影响模式。见上面 `ftrace_pg` / `ftrace_mfentry`
            // 注释（内核 `CFLAGS_REMOVE_<file>.o = -pg` 依赖这一条）。
            "-pg" => {
                ftrace_pg = true;
                ftrace_mode = if ftrace_mfentry {
                    FtraceMode::FEntry
                } else {
                    FtraceMode::MCount
                };
            },
            "-mfentry" => {
                ftrace_mfentry = true;
                if ftrace_pg {
                    ftrace_mode = FtraceMode::FEntry;
                }
            },
            // 只开记录，不改插桩模式：见 `TargetOptions::record_mcount` 的注释。
            "-mrecord-mcount" => record_mcount = true,
            "-finstrument-functions" => instrument_functions = true,
            "-fno-instrument-functions" => instrument_functions = false,
            // Stack protector guard register
            "-mstack-protector-guard-reg=gs" => {
                stack_protector_guard_reg = StackGuardReg::Gs;
            }
            "-mstack-protector-guard-reg=fs" => {
                stack_protector_guard_reg = StackGuardReg::Fs;
            }
            a if a.starts_with("-mstack-protector-guard-symbol=") => {
                let sym = &a["-mstack-protector-guard-symbol=".len()..];
                if !sym.is_empty() {
                    stack_protector_guard_symbol = Some(sym.to_string());
                }
            }
            // Stack clash protection
            "-fstack-clash-protection" => stack_clash_protection = true,
            // Optimizer semantics flags
            "-fno-strict-aliasing" => strict_aliasing = false,
            "-fstrict-aliasing" => strict_aliasing = true,
            "-fno-strict-overflow" => strict_overflow = false,
            // Fast math
            "-ffast-math" => {
                fast_math = true;
                strict_aliasing = false;
                strict_overflow = false;
            }
            "-fno-fast-math" => fast_math = false,
            // FP contraction mode
            "-ffp-contract=fast" => fp_contract_mode = FpContractMode::Fast,
            "-ffp-contract=on" => fp_contract_mode = FpContractMode::On,
            "-ffp-contract=off" => fp_contract_mode = FpContractMode::Off,
            "-ffp-contract=default" => fp_contract_mode = FpContractMode::Default,
            // wchar_t size
            "-fshort-wchar" => short_wchar = true,
            // Common symbol handling
            "-fno-common" => no_common = true,
            // Incremental compilation (source hash cache)
            "-fcached" | "--incremental" => incremental = true,
            "-fno-cached" | "--no-incremental" => incremental = false,
            "-fno-asynchronous-unwind-tables" | "-fno-unwind-tables" => {
                unwind_tables = false;
            }
            "-mfunction-return=thunk-extern" => {
                function_return_thunk_extern = true;
            }
            "-mfunction-return=keep" => {
                function_return_thunk_extern = false;
            }
            a if a.starts_with("-fpatchable-function-entry=") => {
                let spec = a
                    .strip_prefix("-fpatchable-function-entry=")
                    .unwrap_or_default();
                let parts: Vec<&str> = spec.split(',').collect();
                if parts.is_empty() || parts.len() > 2 || parts.iter().any(|p| p.is_empty()) {
                    return Err(CliError::new("invalid -fpatchable-function-entry value"));
                }
                let n = parts[0]
                    .parse::<usize>()
                    .map_err(|_| CliError::new("invalid -fpatchable-function-entry N"))?;
                let m = if parts.len() == 2 {
                    parts[1]
                        .parse::<usize>()
                        .map_err(|_| CliError::new("invalid -fpatchable-function-entry M"))?
                } else {
                    0
                };
                if m > n {
                    return Err(CliError::new("-fpatchable-function-entry M must be <= N"));
                }
                patchable_function_entry = Some((n, m));
            }
            "-mindirect-branch=thunk-extern" => {
                indirect_branch_thunk_extern = true;
            }
            // clang 的外联蹦床形（内核 `arch/x86/Makefile:20` 的 RETPOLINE_CFLAGS）：C 层面
            // 每一条间接调用/跳转都必须发成 `call/jmp __x86_indirect_thunk_<reg>`，由内核的
            // `patch_retpoline()` 在启动时按站点改回 `call *%reg`。
            "-mretpoline-external-thunk" => {
                indirect_branch_thunk_extern = true;
            }
            "-mindirect-branch=keep" => {
                indirect_branch_thunk_extern = false;
            }
            "-trigraphs" => {
                trigraphs = true;
            }
            // -march=<name> / -mtune=<name> / -mcpu=<name>
            a if a.starts_with("-march=") => {
                march = Some(a["-march=".len()..].to_string());
            }
            a if a.starts_with("-mtune=") => {
                mtune = Some(a["-mtune=".len()..].to_string());
            }
            a if a.starts_with("-mcpu=") => {
                mcpu = Some(a["-mcpu=".len()..].to_string());
            }
            // ARM instruction mode selection
            "-mthumb" => {
                arm_instruction_mode = ArmInstructionMode::Thumb;
            }
            "-marm" => {
                arm_instruction_mode = ArmInstructionMode::Arm;
            }
            // Float ABI selection
            a if a.starts_with("-mfloat-abi=") => {
                let abi_str = &a["-mfloat-abi=".len()..];
                float_abi = match abi_str {
                    "soft" => FloatAbi::Soft,
                    "softfp" => FloatAbi::SoftFp,
                    "hard" => FloatAbi::Hard,
                    _ => {
                        return Err(CliError::new(&format!(
                            "unknown float ABI '{}': expected soft, softfp, or hard",
                            abi_str
                        )));
                    }
                };
                float_abi_explicit = true;
            }
            // GCC 警告/诊断类选项 - 接受但忽略
            "-pedantic"
            | "-pedantic-errors"
            | "-ansi"
            | "-traditional"
            | "-Wmissing-prototypes"
            | "-Wstrict-prototypes"
            | "-Wold-style-definition"
            | "-Wmissing-format-attribute"
            | "-Wno-long-long"
            | "-Wc++-compat"
            | "-Wcast-qual" => {}
            // -w: 抑制所有警告 (GCC 语义). dcc 默认不因警告而失败, 故接受为无操作.
            "-w" => {}
            // GCC -U 取消宏定义。此前这一格「接受但忽略」，于是连内置宏都删不掉：
            // dcc 预置的 likely/unlikely 函数宏会把 GCC 源码里的同名成员函数吞成
            // 空名（详见 preproc.rs::DCC_UNDEF_SENTINEL 注释）。这里按命令行顺序
            // 编码进 defines，由预处理阶段统一按序应用。
            "-U" => {
                i += 1;
                let name = args
                    .get(i)
                    .ok_or_else(|| CliError::new("missing arg after -U"))?;
                defines.push((
                    name.clone(),
                    Some(crate::preproc::DCC_UNDEF_SENTINEL.to_string()),
                ));
            }
            a if a.starts_with("-U") && a.len() > 2 => {
                defines.push((
                    a[2..].to_string(),
                    Some(crate::preproc::DCC_UNDEF_SENTINEL.to_string()),
                ));
            }
            // -fcf-protection: 控制流保护。`branch`/`full` 要在函数入口发 endbr64；
            // `none`/`return` 不发（return 那档是 shadow stack，x86_64 上是别的指令）。
            "-fcf-protection" | "-fcf-protection=full" | "-fcf-protection=branch" => {
                cf_protection = true;
            },
            "-fcf-protection=none" | "-fcf-protection=return" => {
                cf_protection = false;
            }
            // -Wshadow=*: 接受但忽略
            a if a.starts_with("-Wshadow") => {}
            // `-P`: 抑制 `# N "file"` 行标记（GCC 同义）。ccache 一类工具靠这些
            // 标记把 `-E` 输出映射回源文件；不要标记的调用方用 `-P` 关掉。
            "-P" => no_linemarkers = true,
            "-C" => {} // GCC -C: 预处理保留注释 (内核 linker script 使用)
            // -W* 警告选项 - 忽略
            a if a.starts_with("-W") => {}
            // -m* 机器选项
            "-m32" => m32 = true,
            // -m16: 16 位实模式。汇编输入走 `as --32`（GAS 无 `-m16`，代码宽度由
            // 源里的 `.code16` 决定）；C 输入由 x86-16 后端发射 ELF32/EM_386 对象。
            "-m16" => m16 = true,
            // -mregparm=N: i386 前 N 个整数参数走 eax/edx/ecx（GCC 只接受 0..=3）。
            // 真实 ABI 由 x86-16 后端实现；这里解析并存储，非法值立即报错。
            a if a.starts_with("-mregparm=") => {
                let val = &a["-mregparm=".len()..];
                match val.parse::<u8>() {
                    Ok(n) if n <= 3 => mregparm = Some(n),
                    _ => {
                        return Err(CliError::new(&format!(
                            "invalid -mregparm value '{}': expected 0..=3",
                            val
                        )))
                    },
                }
            }
            // -mpreferred-stack-boundary=N: 接受任意值, =2 (4 字节) 为
            // 内核默认, 其他值 DCC 不调整栈对齐, 发警告
            a if a.starts_with("-mpreferred-stack-boundary=") => {
                let val = &a["-mpreferred-stack-boundary=".len()..];
                if val != "2" {
                    cli_warnings.push(format!(
                        "ignoring '{}': DCC does not adjust stack alignment",
                        a
                    ));
                }
            }
            // 其余 -m* 机器选项: 已知 GCC/Clang 选项安全忽略，未知选项警告
            a if a.starts_with("-m") => {
                if warn_ignored_option && !is_known_m_option(a) {
                    cli_warnings.push(format!(
                        "unknown -m option ignored: '{}'", a
                    ));
                }
            }
            // -fipa-sra: 启用/禁用跨过程标量替换
            "-fipa-sra" => ipa_sra.enabled = true,
            "-fno-ipa-sra" => ipa_sra.enabled = false,
            // PCH (预编译头): -fpch-include=path / -fpch-create=path / -include-pch=path
            // 这是 GCC/Clang 的 PCH 简化接口: 把一组共享头的预处理结果缓存为
            // .pch 文件, 后续 TU 通过 -fpch-include 直接加载, 跳过对共享头的
            // 重复 lex+展开+条件求值.
            // 注意: 这几条规则必须在 "-f*" 通用 catch-all 之前, 否则被忽略.
            a if a.starts_with("-fpch-include=") => {
                pch_opts.include = Some(a[14..].to_string());
            }
            a if a.starts_with("-fpch-create=") => {
                pch_opts.create = Some(a[13..].to_string());
            }
            a if a.starts_with("-fpch-include-only=") => {
                pch_opts.include_only = Some(a[19..].to_string());
            }
            // --emit-module-file=foo.bmf - 编译 export module 时输出模块接口
            a if a.starts_with("--emit-module-file=") => {
                emit_module_file =
                    Some(PathBuf::from(a["--emit-module-file=".len()..].to_string()));
            }
            // -fno-plt: 内核不使用 PLT, 接受但无操作
            "-fno-plt" => {}
            // 5.4: -ftrampolines / -fno-trampolines: 嵌套函数 trampoline 控制.
            // 当前 dcc 不生成栈上 trampoline (需要可执行栈), 接受选项但无操作.
            // 嵌套函数直接调用通过 __builtin_call_with_static_chain 支持;
            // 取地址场景需用户确保不使用函数指针间接调用嵌套函数.
            "-ftrampolines" | "-fno-trampolines" => {}
            // -falign-jumps=N / -falign-loops=N: 存储实际值用于代码生成
            a if a.starts_with("-falign-jumps=") => {
                let val = &a["-falign-jumps=".len()..];
                if let Ok(n) = val.parse::<u32>() {
                    // 限制为 2 的幂, 最大 32
                    align_jumps = if n <= 1 { 0 } else { n.min(32).next_power_of_two() };
                }
            }
            a if a.starts_with("-falign-loops=") => {
                let val = &a["-falign-loops=".len()..];
                if let Ok(n) = val.parse::<u32>() {
                    align_loops = if n <= 1 { 0 } else { n.min(32).next_power_of_two() };
                }
            }
            // -falign-functions=N: 函数入口对齐 (内核靠它得到 16 字节函数对齐)
            a if a.starts_with("-falign-functions=") => {
                let val = &a["-falign-functions=".len()..];
                if let Ok(n) = val.parse::<u32>() {
                    align_functions = if n <= 1 { 0 } else { n.min(4096).next_power_of_two() };
                }
            }
            // -fmin-function-alignment=N: GCC 14+ 为内核 `CONFIG_FUNCTION_ALIGNMENT` 引入的
            // 写法，与 `-falign-functions=N` 同义。内核 `Makefile` 先用 `cc-option` 探这个
            // 选项，探到了就只传它、不再传 `-falign-functions`；这里不认它的话，探测会把
            // 内核引到一条「看起来支持、实际被吐掉」的路子上，函数就完全不对齐了。
            a if a.starts_with("-fmin-function-alignment=") => {
                let val = &a["-fmin-function-alignment=".len()..];
                if let Ok(n) = val.parse::<u32>() {
                    align_functions = if n <= 1 { 0 } else { n.min(4096).next_power_of_two() };
                }
            }
            // `-fpreprocessed`: 输入已经过一次预处理（ccache/distcc 直传 `.i`）。
            // 预处理阶段据此停止宏展开，也不再处理 #define/#include/#if 一族，
            // 只保留行标记与 #pragma —— 与 GCC 口径一致。`-fno-preprocessed`
            // 允许命令行后置覆盖。
            "-fpreprocessed" => preprocessed_input = true,
            "-fno-preprocessed" => preprocessed_input = false,
            // -f* 其他选项 - 已知 GCC/Clang 选项安全忽略，未知选项警告
            a if a.starts_with("-f") => {
                if warn_ignored_option && !is_known_f_option(a) {
                    cli_warnings.push(format!(
                        "unknown -f option ignored: '{}'", a
                    ));
                }
            }
            // -std=* 已经处理过了
            // -include, -isystem 等
            "-include" => {
                i += 1;
                let f = args
                    .get(i)
                    .ok_or_else(|| CliError::new("missing arg after -include"))?;
                force_includes.push(f.clone());
            }
            "-isystem" => {
                i += 1;
                system_paths.push(PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| CliError::new("missing arg after -isystem"))?,
                ));
            }
            a if a.starts_with("-include") => {
                force_includes.push(a[8..].to_string());
            }
            a if a.starts_with("-isystem") => {
                system_paths.push(PathBuf::from(&a[8..]));
            }
            "-iquote" => {
                i += 1;
                quote_paths.push(PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| CliError::new("missing arg after -iquote"))?,
                ));
            }
            a if a.starts_with("-iquote") => {
                quote_paths.push(PathBuf::from(&a[7..]));
            }
            "-idirafter" => {
                i += 1;
                after_paths.push(PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| CliError::new("missing arg after -idirafter"))?,
                ));
            }
            a if a.starts_with("-idirafter") => {
                after_paths.push(PathBuf::from(&a[10..]));
            }
            // -M/-MM: 仅生成依赖文件, 不编译 (输出到 stdout 或 -MF 指定文件)
            "-M" => {
                gen_dep = true;
                dep_mmd_only = false;
                dep_no_compile = true;
            }
            "-MM" => {
                gen_dep = true;
                dep_mmd_only = true;
                dep_no_compile = true;
            }
            // -MD/-MMD: 编译同时生成依赖文件
            "-MD" => {
                gen_dep = true;
                dep_mmd_only = false;
            }
            "-MMD" => {
                gen_dep = true;
                dep_mmd_only = true;
            }
            // -MF <file>: 依赖文件路径
            "-MF" => {
                i += 1;
                let f = args
                    .get(i)
                    .ok_or_else(|| CliError::new("missing arg after -MF"))?;
                dep_file = Some(PathBuf::from(f));
            }
            // -MT <target>: 依赖中的目标名 (字面值)
            "-MT" => {
                i += 1;
                dep_target = Some(
                    args.get(i)
                        .ok_or_else(|| CliError::new("missing arg after -MT"))?
                        .clone(),
                );
                dep_quote_target = false;
            }
            // -MQ <target>: 依赖中的目标名 (转义 $ 等特殊字符)
            "-MQ" => {
                i += 1;
                dep_target = Some(
                    args.get(i)
                        .ok_or_else(|| CliError::new("missing arg after -MQ"))?
                        .clone(),
                );
                dep_quote_target = true;
            }
            // -MP: 为头文件生成空依赖目标 (防止删除头文件后 make 报错)
            "-MP" => {
                dep_phony = true;
            }
            "-dump-ast" => dump_ast = true,
            "-v" | "--verbose" => verbose = true,
            // -print-file-name=<file>: GCC 用于查找库/插件/头文件路径。
            //
            // `include` 不再拉 gcc 去问：那会让 dcc 的探针变成 gcc 的探针（gcc 被
            // PATH 陷阱时静默答错），也与「全链不起 gcc」相抵。直接用与预处理阶段
            // 同一份发现逻辑（`preproc::host_gcc_include_dirs`）。
            a if a.starts_with("-print-file-name=") => {
                let filename = &a[17..];
                if filename == "include" {
                    match crate::preproc::host_gcc_include_dirs().first() {
                        Some(p) => println!("{}", p.display()),
                        // 与 gcc 同口径：找不到时原样回显 "include"
                        None => println!("include"),
                    }
                } else {
                    // 其他文件: 返回文件名本身 (表示找不到)
                    println!("{}", filename);
                }
                std::process::exit(0);
            },
            // -print-search-dirs: 输出搜索目录
            "-print-search-dirs" => {
                println!();
                std::process::exit(0);
            }
            "-dumpversion" => {
                println!("{}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "-dumpfullversion" => {
                println!("{}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "-dumpmachine" => {
                println!("{}", target.as_str());
                std::process::exit(0);
            }
            // GCC 兼容: -V / -qversion 输出版本信息
            "-V" | "-qversion" => {
                println!("dcc (GCC) {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            // GCC 兼容: --print-prog-name=<name> / -print-prog-name=<name>
            // 输出程序路径。**单横线连写**那一形是 GCC 的 `configure` 用来找
            // `ld` 的 (`$CC -print-prog-name=ld`, 见 gcc/configure 的
            // `gcc_cv_prog_ld`), 旧实现只认双横线 ⇒ 子配置报 unknown flag。
            a if a.starts_with("--print-prog-name=") || a.starts_with("-print-prog-name=") => {
                let prog = a.split_once('=').map(|(_, p)| p).unwrap_or("");
                // 在 PATH 中查找程序, 找到则输出完整路径, 否则输出名字
                if let Ok(path) = which(prog) {
                    println!("{}", path);
                } else {
                    println!("{}", prog);
                }
                std::process::exit(0);
            }
            // --print-prog-name (无参数, configure 探测用)
            "--print-prog-name" => {
                std::process::exit(0);
            }
            "-print-prog-name" => {
                // -print-prog-name <name> (两参数形式)
                i += 1;
                let prog = args.get(i).map(|s| s.as_str()).unwrap_or("");
                if let Ok(path) = which(prog) {
                    println!("{}", path);
                } else {
                    println!("{}", prog);
                }
                std::process::exit(0);
            }
            "--version" => {
                // 逐行写并**忽略写失败**：kbuild 的 `CC_VERSION_TEXT` 是
                // `$(CC) --version | head -n 1`，head 读完第一行就把管道关掉，
                // 后面几行的写入必然 EPIPE。`println!` 遇写错误会 panic，而 release
                // 是 `panic = "abort"`，于是每次 make 解析 Makefile 都能看到一条
                // `Aborted (core dumped)`（且 `CC_VERSION_TEXT` 被记成空串）。
                // gcc 在这种情况下是被 SIGPIPE 杀掉的，行为等价，但这里更干净：
                // 写不出去就算了，版本该说的第一行已经说出去了。
                let mut out = std::io::stdout();
                let _ = writeln!(out, "dcc {}", env!("CARGO_PKG_VERSION"));
                let _ = writeln!(out, "Digger C compiler. A suckless C compiler.");
                let _ = writeln!(out, "Target: {}", target.as_str());
                let _ = writeln!(out, "Default std: {}", std.as_str());
                let _ = out.flush();
                std::process::exit(0);
            }
            "--help" | "-h" => {
                print_help();
                std::process::exit(0);
            }
            "-" => {
                inputs.push(PathBuf::from("-"));
            }
            a if a.starts_with('-') => return Err(CliError::new(&format!("unknown flag: {}", a))),
            _ => {
                let p = PathBuf::from(a);
                if in_whole_archive {
                    whole_archive_inputs.push(p.clone());
                }
                inputs.push(p);
            }
        }
        i += 1;
    }

    // 据 --target triple 派生硬浮点: gnueabihf / *-eabihf 隐含 -mfloat-abi=hard,
    // 与 GCC 行为一致 (用户未显式给 -mfloat-abi= 时)。TargetTriple.abi 不区分
    // gnueabi/gnueabihf (都归 Gnu), 故用原始 triple 文本判定。
    if !float_abi_explicit {
        if let Some(ref raw) = target_raw {
            let tail = raw.rsplit('-').next().unwrap_or("");
            if tail == "gnueabihf" || tail == "eabihf" {
                float_abi = FloatAbi::Hard;
            }
        }
    }

    if lto_enabled && !no_function_sections {
        function_sections = true;
    }

    // Auto-enable gc-sections when both function-sections and data-sections are set
    // This is common for bare-metal embedded targets to minimize code size
    if function_sections && data_sections && !gc_sections {
        gc_sections = true;
    }

    // `-r` 是「合并成一个 ET_REL」：输入可以是 `.o`/`.a`，也可以是 `.c`
    // （driver 先编成临时对象再合并）。位码只服务这一次合并，所以只有
    // `-r` 才让 codegen 发 `.dcc.lto`。
    let link_mode = relocatable_link && !inputs.is_empty();

    if link_mode && (emit_asm || preprocess_only || syntax_only || dump_ast) {
        return Err(CliError::new("link mode (-r) cannot combine with -S/-E/-fsyntax-only"));
    }

    if !link_mode && inputs.len() > 1 {
        let is_source = |p: &PathBuf| -> bool {
            matches!(
                p.extension().and_then(|e| e.to_str()),
                Some("c")
                    | Some("C")
                    | Some("S")
                    | Some("s")
                    | Some("cpp")
                    | Some("cc")
                    | Some("cxx")
                    | Some("CPP")
                    | Some("CXX")
            )
        };
        let all_sources = inputs.iter().all(is_source);
        let all_objects = inputs.iter().all(|p| {
            matches!(p.extension().and_then(|e| e.to_str()), Some("o") | Some("a") | Some("obj"))
        });
        if all_sources && (relocatable || emit_asm || preprocess_only || syntax_only) {
            // Multi-file -c/-S/-E/-fsyntax-only: allowed, each file
            // compiled independently. -o is forbidden with multiple inputs.
            if output_explicit {
                return Err(CliError::new("cannot specify -o with multiple input files"));
            }
        } else if all_sources {
            // 多个源文件 → 编译+链接成单个可执行文件 (gcc 行为)。
            // driver 的 compile_and_link_multiple 会把每个 .c 编成临时 .o 再
            // 统一链接; -o 作为最终可执行名 (此处允许, 与 -c/-S 分支不同)。
        } else if all_objects {
            // 所有输入是 .o/.a 文件: 不设置 built_link,
            // 让 driver 的 needs_host_cc_link 决定是否委托 host cc
            // (包含 .a 文件时必须走 host cc)
        } else {
            // 混合 .c 与 .o/.a (gcc 允许): driver 的 compile_and_link_multiple
            // 把 .c 编成临时 .o 后与给定的 .o/.a 一起链接成可执行文件。
        }
    } else if !link_mode && inputs.len() == 1 {
        // 单个 .o 文件输入: 不设置 built_link, 让 driver 的
        // needs_host_cc_link 委托 host cc 做最终链接 (内置链接器
        // 无法解析 libc 符号, GCC 构建等场景需要 host cc 链接).
    }

    // -j0 无意义，报错
    if jobs == Some(0) {
        return Err(CliError::new("-j must be >= 1"));
    }

    // `-m16`/`-m32` 落成 triple 上的 x86 宽度：预定义宏、指针宽度全按 32 位口径，
    // 与 gcc `-m32` 对齐（`__x86_64__` 一族必须消失，否则 `#ifndef __x86_64__`
    // 圈住的 32 位专用汇编会被裁掉）。`-m16` 记 16：ABI 同为 ILP32，但代码生成
    // 路由到 code16 后端（默认操作数 16 / 32 位操作 0x66）。
    if matches!(target.arch, Arch::X86_64) {
        if m32 {
            target.x86_bits = 32;
        } else if m16 {
            target.x86_bits = 16;
        }
    }

    // -E 模式允许没有输入文件 (从 stdin 读取)
    if !preprocess_only {
        if inputs.is_empty() && !link_mode {
            return Err(CliError::new("no input file"));
        }
        let first = inputs
            .first()
            .cloned()
            .unwrap_or_else(|| PathBuf::from("-"));
        // -c / -S 模式默认输出扩展名（单 TU 编译）
        // Multi-file: output stays "a.out"; driver computes per-file names.
        if !link_mode && output == *"a.out" && inputs.len() == 1 {
            // GCC: `dcc -c -` -> `a.o`; `dcc -S -` -> `a.s`
            let stem = if first.as_os_str() == "-" {
                "a".to_string()
            } else {
                first
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string()
            };
            if emit_asm {
                output = PathBuf::from(format!("{}.s", stem));
            } else if relocatable {
                output = PathBuf::from(format!("{}.o", stem));
            }
        }
        // 如果未指定 dep_file 但启用了 dep, 用输出文件名替换扩展名为 .o 后加 .d
        // Multi-file: dep_file left for driver to compute per-file.
        let dep_file = dep_file.or_else(|| {
            if gen_dep && !link_mode && (relocatable || emit_asm) && inputs.len() == 1 {
                let stem = if first.as_os_str() == "-" {
                    "a".to_string()
                } else {
                    first
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string()
                };
                Some(PathBuf::from(format!("{}.d", stem)))
            } else {
                None
            }
        });
        let dep_target = dep_target.or_else(|| {
            // -M/-MM: 默认目标由 driver 从输入文件名推导 (stem.o)
            // -MD/-MMD: 默认目标为输出文件名
            if gen_dep && !dep_no_compile {
                Some(output.display().to_string())
            } else {
                None
            }
        });
        let parallel_codegen = opt >= 2 && parallel_codegen_requested();
        let mut all_link_opts = crate::link::link_opts::LinkOpts::from_env();
        for z in &link_opts_z {
            all_link_opts.parse_z(z).map_err(|e| CliError::new(&e))?;
        }
        if no_semantic_interposition {
            all_link_opts.no_semantic_interposition = true;
        }
        if semantic_interposition {
            all_link_opts.semantic_interposition = true;
        }
        if gdb_index {
            all_link_opts.gdb_index = true;
        }
        if let Some(ref c) = compress_debug {
            all_link_opts.compress_debug = Some(c.clone());
        }
        if let Some(n) = lto_partitions {
            all_link_opts.lto_partitions = Some(n);
        }
        if let Some(ref fl) = fuse_ld {
            all_link_opts.fuse_ld = Some(fl.clone());
        }
        if !link_rpath.is_empty() {
            all_link_opts.rpath = Some(link_rpath.join(":"));
        }
        if !link_runpath.is_empty() {
            all_link_opts.runpath = Some(link_runpath.join(":"));
        }
        all_link_opts.rpath_link = link_rpath_link.clone();
        // 解析完成后校验 offload 参数值 (非法 triple / arch 带具体值报错)
        if let Err(e) = offload.validate() {
            return Err(CliError::new(&e));
        }
        Ok(Config {
            inputs,
            output,
            output_explicit,
            opt,
            size_opt,
            std,
            target,
            freestanding,
            link_static,
            static_libstdcxx,
            include_paths,
            system_paths,
            quote_paths,
            after_paths,
            defines,
            dump_ast,
            verbose,
            relocatable,
            link_mode,
            emit_asm,
            asm_fallback,
            preprocess_only,
            dump_macros,
            no_linemarkers,
            preprocessed_input,
            force_includes,
            pch_opts,
            syntax_only,
            emit_module_file,
            dep_file,
            dep_target,
            gen_dep,
            dep_mmd_only,
            dep_phony,
            dep_no_compile,
            dep_quote_target,
            red_zone,
            frame_pointer,
            sse,
            kernel_code_model,
            auto_var_init_zero,
            fp_int_builtin_inexact: fp_int_builtin_inexact.unwrap_or(!matches!(
                std,
                StdMode::C23 | StdMode::Gnu23 | StdMode::C2Y | StdMode::GnuC2Y
            )),
            stack_protector,
            stack_protector_strong,
            unwind_tables,
            function_return_thunk_extern,
            indirect_branch_thunk_extern,
            patchable_function_entry,
            cf_protection,
            debug_level,
            debug_line_tables_only,
            dwarf_version,
            lto_enabled,
            emit_lto_bitcode: lto_enabled && relocatable_link,
            function_sections,
            data_sections,
            gc_sections,
            specs,
            output_format,
            sanitizers: SanitizerFlags::from_args(args)?,
            input_lang,
            as_options,
            m32,
            m16,
            mregparm,
            parallel_codegen,
            jobs,
            permissive,
            gnu89_inline,
            cxx_native_mode,
            raw_args: args.to_vec(),
            built_link,
            output_kind,
            soname: soname.clone(),
            linker_entry: linker_entry.clone(),
            linker_lto,
            exclude_libs: exclude_libs.clone(),
            build_id,
            no_undefined_version,
            link_opts: all_link_opts,
            link_libs: link_libs.clone(),
            whole_archive_libs: whole_archive_libs.clone(),
            whole_archive_inputs: whole_archive_inputs.clone(),
            lib_search_paths: lib_search_paths.clone(),
            host_link_args: host_link_args.clone(),
            gc_sections_root: gc_sections_root.clone(),
            no_semantic_interposition,
            semantic_interposition,
            fuse_ld: fuse_ld.clone(),
            gdb_index,
            compress_debug: compress_debug.clone(),
            lto_partitions,
            trapv,
            bounds_check,
            warn_int_conversion,
            warn_incompatible_ptr_types,
            warn_int_truncation,
            warn_implicit_decl,
            warn_implicit_int,
            warn_implicit_fallthrough,
            warn_return_mismatch,
            warn_undef,
            undef_builtins,
            diag_color,
            diag_format,
            diag_show_template_tree,
            bootstrap_compare: bootstrap_compare.clone(),
            sysroot: sysroot.clone(),
            vdso: vdso.clone(),
            linker_script: linker_script.clone(),
            ftrace_mode,
            record_mcount,
            instrument_functions,
            stack_protector_guard_reg,
            stack_protector_guard_symbol,
            stack_clash_protection,
            strict_aliasing,
            strict_overflow,
            pic,
            short_wchar,
            no_common,
            incremental,
            cpu_feature_overrides,
            cli_warnings,
            file_prefix_maps: file_prefix_maps.clone(),
            macro_prefix_maps: macro_prefix_maps.clone(),
            macro_backtrace_limit,
            trigraphs,
            march: march.clone(),
            mtune: mtune.clone(),
            mcpu: mcpu.clone(),
            arm_instruction_mode,
            float_abi,
            fast_math,
            fp_contract_mode,
            align_loops,
            align_jumps,
            align_functions,
            profile_parse,
            ipa_sra: {
                let mut c = ipa_sra;
                c.opt_level = opt;
                c
            },
            profile: merge_profile_config(profile, offload),
        })
    } else {
        if inputs.is_empty() {
            inputs.push(PathBuf::from("-"));
        }
        let parallel_codegen = opt >= 2 && parallel_codegen_requested();
        Ok(Config {
            inputs,
            output,
            output_explicit,
            opt,
            size_opt,
            std,
            target,
            freestanding,
            link_static,
            static_libstdcxx,
            include_paths,
            system_paths,
            quote_paths,
            after_paths,
            defines,
            dump_ast,
            verbose,
            relocatable,
            link_mode: false,
            emit_asm,
            asm_fallback,
            preprocess_only,
            dump_macros,
            no_linemarkers,
            preprocessed_input,
            force_includes,
            pch_opts,
            syntax_only,
            emit_module_file: None,
            dep_file,
            dep_target,
            gen_dep,
            dep_mmd_only,
            dep_phony,
            dep_no_compile,
            dep_quote_target,
            red_zone,
            frame_pointer,
            sse,
            kernel_code_model,
            auto_var_init_zero,
            fp_int_builtin_inexact: fp_int_builtin_inexact.unwrap_or(!matches!(
                std,
                StdMode::C23 | StdMode::Gnu23 | StdMode::C2Y | StdMode::GnuC2Y
            )),
            stack_protector,
            stack_protector_strong,
            unwind_tables,
            function_return_thunk_extern,
            indirect_branch_thunk_extern,
            patchable_function_entry,
            cf_protection,
            debug_level,
            debug_line_tables_only,
            dwarf_version,
            lto_enabled,
            emit_lto_bitcode: lto_enabled && relocatable_link,
            function_sections,
            data_sections,
            gc_sections,
            specs,
            output_format,
            sanitizers: SanitizerFlags::from_args(args)?,
            input_lang,
            as_options,
            m32,
            m16,
            mregparm,
            parallel_codegen,
            jobs,
            permissive,
            gnu89_inline,
            cxx_native_mode,
            raw_args: args.to_vec(),
            built_link: false,
            output_kind: LinkerOutputKind::Executable,
            soname: None,
            linker_entry: None,
            linker_lto: false,
            exclude_libs: Vec::new(),
            build_id: BuildIdStyle::None,
            no_undefined_version: false,
            link_opts: crate::link::link_opts::LinkOpts::from_env(),
            link_libs: Vec::new(),
            host_link_args: Vec::new(),
            whole_archive_libs: Vec::new(),
            whole_archive_inputs: Vec::new(),
            lib_search_paths: Vec::new(),
            gc_sections_root: Vec::new(),
            no_semantic_interposition: false,
            semantic_interposition: false,
            fuse_ld: None,
            gdb_index: false,
            compress_debug: None,
            lto_partitions: None,
            trapv,
            bounds_check,
            warn_int_conversion,
            warn_incompatible_ptr_types,
            warn_int_truncation,
            warn_implicit_decl,
            warn_implicit_int,
            warn_implicit_fallthrough,
            warn_return_mismatch,
            warn_undef,
            undef_builtins,
            diag_color,
            diag_format,
            diag_show_template_tree,
            bootstrap_compare,
            sysroot,
            vdso,
            linker_script,
            ftrace_mode,
            record_mcount,
            instrument_functions,
            stack_protector_guard_reg,
            stack_protector_guard_symbol,
            stack_clash_protection,
            strict_aliasing,
            strict_overflow,
            pic,
            short_wchar,
            no_common,
            incremental,
            cpu_feature_overrides,
            cli_warnings,
            file_prefix_maps: file_prefix_maps.clone(),
            macro_prefix_maps: macro_prefix_maps.clone(),
            macro_backtrace_limit,
            trigraphs,
            march: march.clone(),
            mtune: mtune.clone(),
            mcpu: mcpu.clone(),
            arm_instruction_mode,
            float_abi,
            fast_math,
            fp_contract_mode,
            align_loops,
            align_jumps,
            align_functions,
            profile_parse,
            ipa_sra: {
                let mut c = ipa_sra;
                c.opt_level = opt;
                c
            },
            profile: merge_profile_config(profile, offload),
        })
    }
}

/// 简易 `which` 实现: 在 PATH 中查找可执行文件。
fn which(prog: &str) -> Result<String, ()> {
    if prog.contains('/') {
        return if std::path::Path::new(prog).exists() {
            Ok(prog.to_string())
        } else {
            Err(())
        };
    }
    if let Ok(path) = std::env::var("PATH") {
        for dir in path.split(':') {
            let full = format!("{}/{}", dir, prog);
            if std::path::Path::new(&full).exists() {
                return Ok(full);
            }
        }
    }
    Err(())
}

/// 拆分 `-fopenmp-targets=` 的逗号分隔 triple 列表 (去空白/去空项).
fn split_offload_list(s: &str) -> Vec<String> {
    s.split(',')
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect()
}

/// 把 `offload` 子状态合并到 `profile` 顶层 (openmp / cuda / hip / targets).
fn merge_profile_config(
    mut p: crate::profile::ProfileConfig,
    o: crate::profile::offload::OffloadConfig,
) -> crate::profile::ProfileConfig {
    p.openmp = o.openmp || o.openmp_simd;
    p.openmp_target = if o.target_triples.is_empty() {
        None
    } else {
        Some(o.target_triples.join(","))
    };
    p.cuda = o.cuda;
    p.hip = o.hip;
    p.offload = o;
    p
}

fn print_help() {
    println!("dcc - suckless C compiler");
    println!();
    println!("USAGE:");
    println!("    dcc [options] <input.c>              compile / assemble one TU");
    println!("    dcc -c -o out.o input.c            emit relocatable object");
    println!("    dcc -r -o merged.o a.o b.o         merge .o via host ld(1)");
    println!("    dcc -r -flto -o merged.o a.o b.o   merge + .llvm.lto + gc-sections");
    println!();
    println!("LINKING NOTE:");
    println!("    dcc supports multi-file parallel compilation with -j:");
    println!("      dcc -c a.c b.c c.c     # compile each to a.o b.o c.o in parallel");
    println!("      dcc -c -j4 a.c b.c     # limit to 4 parallel jobs");
    println!("    Auto/-jN worker counts are capped by available memory");
    println!("    (DCC_JOBS_RSS_MB, default 512 MB per worker; 0 disables the cap).");
    println!("    Multi-file executables:");
    println!("      gcc a.o b.o -o prog    # or: dcc -r -o all.o a.o b.o");
    println!();
    println!("OPTIONS:");
    println!("    -c                  emit relocatable object (.o), do not link");
    println!("    -S                  emit assembly text (.s)");
    println!("    --asm-fallback=gas|error");
    println!("                        inline asm beyond dcc's instruction table:");
    println!("                          error (default) -> hard E0311 per statement");
    println!("                          gas             -> emit whole TU as GAS text");
    println!("                                            (needs backend GasTextOutput,");
    println!("                                             otherwise E0312)");
    println!("    -r                  merge .o files (requires host ld, objcopy)");
    println!("    -flto               per-function sections + .llvm.lto summary");
    println!("    -O0|-O1|-O2|-O3     optimization level (default O0)");
    println!("    -o <file>           output file (default a.out)");
    println!("    -j<N>               multi-file parallel compilation jobs (default: auto)");
    println!("    --target <triple>   target triple (e.g. aarch64-linux-gnu)");
    println!("    -std=c99|gnu11|...  C standard (default gnu23, 与宿主 gcc 15 同档)");
    println!("    -ffreestanding      freestanding (no libc)");
    println!("    -dump-ast           print AST and exit");
    println!("    -E                  preprocess only; emits \"# <line> \"<file>\"\" markers");
    println!("    -P                  with -E: suppress the line markers");
    println!("    -fpreprocessed      input already preprocessed (no macro expansion)");
    // C++ 原生后端开关（行为由 tests/integration/cpp_runtime.rs 的 cpp_cxx_native_*
    // 用例钉住）: 不在 help 里就等于没有落地 —— 用户与脚本需要能显式选路径并验证 native 覆盖率。
    println!("    --cxx-native=<mode> C++ backend: auto (default, native C++ path; fallback to legacy if feature matrix says no) | off (legacy C-text) | on");
    println!("                        on never falls back silently (unsupported => E0500)");
    println!("                        -v prints the decision, fallback reason and path summary");
    println!("    -v, --verbose       verbose output");
    println!("    --version           show version");
    println!("    -h, --help          show this help");
}

#[derive(Debug)]
pub struct CliError {
    pub msg: String,
}
impl CliError {
    pub fn new(m: &str) -> Self {
        Self { msg: m.into() }
    }
    pub fn print(&self) {
        eprintln!("dcc: error: {}", self.msg);
    }
}

#[cfg(test)]
mod tests {
    use super::{parse, InputLang};
    use std::path::PathBuf;

    /// `D813`：默认档那一枚旗。尺 = 宿主 gcc 15.3.0 裸档（`-Q--version` 之外实测 `__STDC_VERSION__` 交
    /// `202311L` ⇒ 其默认是 `-std=gnu23`）；`.work_tmp/st_d813/ruler.py` 十八形 × 两侧同尺。
    /// 显式那一支不许被带歪：`-std=gnu11` 仍落 `Gnu11`、`-std=gnu2x` 仍折成 `Gnu23` 别名。
    #[test]
    fn d813_default_std_follows_the_host_gcc_generation() {
        let argv = |a: &[&str]| -> Vec<String> { a.iter().map(|x| x.to_string()).collect() };
        let cfg = parse(&argv(&["-c", "t.c"])).expect("裸档要能解析");
        assert_eq!(
            cfg.std.as_str(),
            "gnu23",
            "D813: 裸档必须是 gnu23（gcc 15 的默认档）—— 从前是 gnu11 ⇒ C23 拼法在默认档被拒"
        );
        for (flag, want) in [
            ("-std=gnu11", "gnu11"),
            ("-std=c17", "c17"),
            ("-std=gnu2x", "gnu23"),
            ("-std=c23", "c23"),
            ("-std=gnu23", "gnu23"),
            // C2Y 是独立档：别名不许再折成 C23（否则 `-std=c2y` 与 `-std=c23`
            // 在 `as_str()` / `__STDC_VERSION__` 上不可区分）
            ("-std=c2y", "c2y"),
            ("-std=gnu2y", "gnu2y"),
        ] {
            let cfg = parse(&argv(&[flag, "-c", "t.c"])).expect("显式档要能解析");
            assert_eq!(cfg.std.as_str(), want, "D813: 显式 {flag} 那一支不许被带歪");
        }
        // `--help` 自陈的那一档要与实际一致（从前写 gnu11 而实测也是 gnu11 ⇒ 两处一起换）
        let help = include_str!("cli.rs")
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or("");
        assert_eq!(
            help.matches("C standard (default gnu23").count(),
            1,
            "D813: --help 那一行只许一处、且要说默认档"
        );
    }

    #[test]
    fn rpath_is_forwarded_to_host_link_args() {
        for args in [
            vec!["-Wl,-rpath,/opt/lib", "input.c"],
            vec!["-rpath", "/opt/lib", "input.c"],
        ] {
            let args: Vec<String> = args.into_iter().map(String::from).collect();
            let cfg = parse(&args).expect("rpath option should parse");
            assert_eq!(cfg.link_opts.rpath.as_deref(), Some("/opt/lib"));
            assert!(
                cfg.host_link_args
                    .iter()
                    .any(|a| a == "-Wl,-rpath,/opt/lib"),
                "host ld/cc 直驱路径必须拿到 rpath: {:?}",
                cfg.host_link_args
            );
        }
    }

    #[test]
    fn x_language_aliases_are_supported() {
        for (lang, expected) in [
            ("assembler", InputLang::Assembler),
            ("assembler-with-cpp", InputLang::AssemblerWithCpp),
            ("c", InputLang::C),
            ("c-header", InputLang::C),
            ("c++", InputLang::Cpp),
            ("cpp", InputLang::Cpp),
            ("cxx", InputLang::Cpp),
            ("c++-header", InputLang::Cpp),
            ("c++-system-header", InputLang::Cpp),
            ("c++-user-header", InputLang::Cpp),
        ] {
            let args = vec!["-x".to_string(), lang.to_string(), "input".to_string()];
            let cfg = parse(&args).expect("supported -x language should parse");
            assert_eq!(cfg.input_lang, expected, "language: {lang}");
        }
    }

    #[test]
    fn x_unknown_language_is_rejected() {
        let args = vec!["-x".to_string(), "fortran".to_string(), "input".to_string()];
        let err = parse(&args).expect_err("unsupported -x language must fail");
        assert!(err.msg.contains("unsupported -x language: fortran"));
    }
    #[test]
    fn x_missing_language_is_rejected() {
        let args = vec!["-x".to_string(), "input".to_string()];
        let err = parse(&args).expect_err("missing -x language must fail");
        assert!(err.msg.contains("unsupported -x language: input"));
    }
    #[test]
    fn wp_kbuild_dependency_form_is_forwarded() {
        let args = vec![
            "-Wp,-MMD,scripts/mod/.empty.o.d".to_string(),
            "-c".to_string(),
            "scripts/mod/empty.c".to_string(),
        ];
        let cfg = parse(&args).expect("Kbuild -Wp dependency options should parse");

        assert!(cfg.gen_dep);
        assert_eq!(cfg.dep_file, Some(PathBuf::from("scripts/mod/.empty.o.d")));
    }

    #[test]
    fn wp_whitelisted_split_options_are_applied() {
        let args = vec![
            "-Wp,-MMD,deps/main.d,-MT,main.o,-MP".to_string(),
            "-Wp,-I,include,-D,VALUE=7".to_string(),
            "-Wp,-include,forced.h,-isystem,sysroot/include".to_string(),
            "-Wp,-U,OLD,-P,-C,-nostdinc".to_string(),
            "input.c".to_string(),
        ];
        let cfg = parse(&args).expect("whitelisted -Wp options should parse");

        assert!(cfg.gen_dep);
        assert!(cfg.dep_mmd_only);
        assert!(cfg.dep_phony);
        assert_eq!(cfg.dep_file, Some(PathBuf::from("deps/main.d")));
        assert_eq!(cfg.dep_target, Some("main.o".to_string()));
        assert!(!cfg.dep_quote_target, "-MT should not set quote flag");
        assert_eq!(cfg.include_paths, vec![PathBuf::from("include")]);
        assert_eq!(cfg.system_paths, vec![PathBuf::from("sysroot/include")]);
        assert_eq!(cfg.force_includes, vec!["forced.h".to_string()]);
        assert_eq!(
            cfg.defines,
            vec![
                ("VALUE".to_string(), Some("7".to_string())),
                ("OLD".to_string(), Some(crate::preproc::DCC_UNDEF_SENTINEL.to_string())),
            ]
        );
    }

    #[test]
    fn u_option_records_macro_removal_in_order() {
        let undef = crate::preproc::DCC_UNDEF_SENTINEL.to_string();
        let args = vec![
            "-Ulikely".to_string(),
            "-U".to_string(),
            "unlikely".to_string(),
            "-DFOO=1".to_string(),
            "-UFOO".to_string(),
            "input.c".to_string(),
        ];
        let cfg = parse(&args).expect("-U should parse");
        assert_eq!(
            cfg.defines,
            vec![
                ("likely".to_string(), Some(undef.clone())),
                ("unlikely".to_string(), Some(undef.clone())),
                ("FOO".to_string(), Some("1".to_string())),
                ("FOO".to_string(), Some(undef)),
            ]
        );
        assert_eq!(
            cfg.inputs,
            vec![PathBuf::from("input.c")],
            "-U NAME 的 NAME 不能被当成输入文件"
        );
    }

    #[test]
    fn wp_empty_sub_option_is_rejected() {
        let args = vec!["-Wp,-MMD,,dep.d".to_string(), "input.c".to_string()];
        let err = parse(&args).expect_err("empty -Wp sub-options must not parse");
        assert!(err.msg.contains("empty -Wp option"));
    }

    #[test]
    fn unsupported_wp_option_is_rejected() {
        let args = vec!["-Wp,--silently-lost".to_string(), "input.c".to_string()];
        let err = parse(&args).expect_err("unsupported -Wp options must not be ignored");
        assert!(err.msg.contains("unsupported preprocessor option"));
    }

    #[test]
    fn m_flag_sets_dep_no_compile() {
        let args = vec!["-M".to_string(), "input.c".to_string()];
        let cfg = parse(&args).expect("-M should parse");
        assert!(cfg.gen_dep);
        assert!(cfg.dep_no_compile);
        assert!(!cfg.dep_mmd_only, "-M should include system headers");
    }

    #[test]
    fn mm_flag_sets_dep_no_compile_and_mmd() {
        let args = vec!["-MM".to_string(), "input.c".to_string()];
        let cfg = parse(&args).expect("-MM should parse");
        assert!(cfg.gen_dep);
        assert!(cfg.dep_no_compile);
        assert!(cfg.dep_mmd_only, "-MM should exclude system headers");
    }

    #[test]
    fn mq_flag_sets_quote_target() {
        let args = vec![
            "-MD".to_string(),
            "-MQ".to_string(),
            "foo$$bar.o".to_string(),
            "input.c".to_string(),
        ];
        let cfg = parse(&args).expect("-MQ should parse");
        assert!(cfg.gen_dep);
        assert!(cfg.dep_quote_target, "-MQ should set quote flag");
        assert_eq!(cfg.dep_target, Some("foo$$bar.o".to_string()));
    }

    #[test]
    fn mt_flag_clears_quote_target() {
        // -MQ 后接 -MT 应清除 quote 标志
        let args = vec![
            "-MD".to_string(),
            "-MQ".to_string(),
            "quoted.o".to_string(),
            "-MT".to_string(),
            "literal.o".to_string(),
            "input.c".to_string(),
        ];
        let cfg = parse(&args).expect("-MQ then -MT should parse");
        assert!(!cfg.dep_quote_target, "-MT after -MQ should clear quote");
        assert_eq!(cfg.dep_target, Some("literal.o".to_string()));
    }

    #[test]
    fn wp_m_flag_sets_dep_no_compile() {
        let args = vec!["-Wp,-M".to_string(), "input.c".to_string()];
        let cfg = parse(&args).expect("-Wp,-M should parse");
        assert!(cfg.gen_dep);
        assert!(cfg.dep_no_compile);
        assert!(!cfg.dep_mmd_only);
    }

    #[test]
    fn wp_mm_flag_sets_dep_no_compile_and_mmd() {
        let args = vec!["-Wp,-MM".to_string(), "input.c".to_string()];
        let cfg = parse(&args).expect("-Wp,-MM should parse");
        assert!(cfg.gen_dep);
        assert!(cfg.dep_no_compile);
        assert!(cfg.dep_mmd_only);
    }

    #[test]
    fn c_with_fpic_stays_compile_only() {
        let args = vec![
            "-c".to_string(),
            "-fpic".to_string(),
            "-o".to_string(),
            "out.o".to_string(),
            "input.c".to_string(),
        ];
        let cfg = parse(&args).expect("-c -fpic should parse");
        assert!(cfg.relocatable);
        assert!(!cfg.built_link);
        assert!(!cfg.link_mode);
    }

    #[test]
    fn c_with_fpic_uppercase_stays_compile_only() {
        let args = vec![
            "-c".to_string(),
            "-fPIC".to_string(),
            "-o".to_string(),
            "out.o".to_string(),
            "input.c".to_string(),
        ];
        let cfg = parse(&args).expect("-c -fPIC should parse");
        assert!(cfg.relocatable);
        assert!(cfg.pic, "-fPIC 必须记进 cfg.pic（switch 跳表闸门）");
        assert!(!cfg.built_link);
        assert!(!cfg.link_mode);
    }

    #[test]
    fn profile_values_flag_toggles_value_sampling() {
        let cfg = parse(&[
            "-fprofile-values".to_string(),
            "-c".to_string(),
            "input.c".to_string(),
        ])
        .expect("-fprofile-values should parse");
        assert!(cfg.profile.value_sampling);

        let cfg = parse(&[
            "-fprofile-values".to_string(),
            "-fno-profile-values".to_string(),
            "-c".to_string(),
            "input.c".to_string(),
        ])
        .expect("-fno-profile-values should parse");
        assert!(!cfg.profile.value_sampling);
    }

    #[test]
    fn later_fno_stack_protector_disables_stack_protector() {
        let args = vec![
            "-fstack-protector-strong".to_string(),
            "-fno-stack-protector".to_string(),
            "-c".to_string(),
            "input.c".to_string(),
        ];
        let cfg = parse(&args).expect("stack protector flags should parse");
        assert!(!cfg.stack_protector);
    }

    #[test]
    fn later_stack_protector_reenables_stack_protector() {
        let args = vec![
            "-fno-stack-protector".to_string(),
            "-fstack-protector-strong".to_string(),
            "-c".to_string(),
            "input.c".to_string(),
        ];
        let cfg = parse(&args).expect("stack protector flags should parse");
        assert!(cfg.stack_protector);
    }

    #[test]
    fn patchable_function_entry_parses_and_rejects_invalid_values() {
        let cfg = parse(&[
            "-fpatchable-function-entry=16,8".to_string(),
            "-c".to_string(),
            "input.c".to_string(),
        ])
        .expect("valid patchable entry should parse");
        assert_eq!(cfg.patchable_function_entry, Some((16, 8)));

        for flag in [
            "-fpatchable-function-entry=",
            "-fpatchable-function-entry=abc",
            "-fpatchable-function-entry=16,abc",
            "-fpatchable-function-entry=16,17",
            "-fpatchable-function-entry=16,8,1",
        ] {
            let err = parse(&[flag.to_string(), "input.c".to_string()])
                .expect_err("invalid patchable entry should fail");
            assert!(err.msg.contains("patchable-function-entry"));
        }
    }

    #[test]
    fn function_return_thunk_flags_parse_last_wins() {
        let cfg = parse(&[
            "-mfunction-return=thunk-extern".to_string(),
            "-c".to_string(),
            "input.c".to_string(),
        ])
        .expect("return thunk flag should parse");
        assert!(cfg.function_return_thunk_extern);

        let cfg = parse(&[
            "-mfunction-return=thunk-extern".to_string(),
            "-mfunction-return=keep".to_string(),
            "-c".to_string(),
            "input.c".to_string(),
        ])
        .expect("keep should parse after thunk");
        assert!(!cfg.function_return_thunk_extern);
    }

    #[test]
    fn multiple_c_sources_link_to_exe_allowed() {
        // gcc 行为: 多个 .c 源文件可在单次调用里编译+链接成可执行文件 (driver 的
        // compile_and_link_multiple)。CLI 解析层不再拒绝。
        let args = vec![
            "-o".to_string(),
            "prog".to_string(),
            "a.c".to_string(),
            "b.c".to_string(),
        ];
        let cfg = parse(&args).expect("multi .c should parse (compile+link to exe)");
        assert_eq!(cfg.inputs.len(), 2);
        assert_eq!(cfg.output.to_str(), Some("prog"));
        assert!(!cfg.relocatable);
        assert!(!cfg.emit_asm);
    }

    #[test]
    fn r_link_mode_accepts_single_object() {
        let args = vec![
            "-r".to_string(),
            "-o".to_string(),
            "merged.o".to_string(),
            "a.o".to_string(),
        ];
        let cfg = parse(&args).expect("single .o -r link");
        assert!(cfg.link_mode);
        assert!(cfg.relocatable);
    }

    #[test]
    fn r_link_mode_accepts_source_inputs() {
        // `-r` 直接吃源码：driver 先编成临时对象（带 `.dcc.lto`）再合并。
        let args = vec![
            "-r".to_string(),
            "-flto".to_string(),
            "-o".to_string(),
            "out.o".to_string(),
            "foo.c".to_string(),
        ];
        let cfg = parse(&args).expect("-r with .c must be accepted");
        assert!(cfg.link_mode);
        assert!(cfg.relocatable);
        assert!(cfg.emit_lto_bitcode, "-r -flto 是位码的唯一发射场景");
    }

    #[test]
    fn two_object_r_link_mode() {
        let args = vec![
            "-r".to_string(),
            "-flto".to_string(),
            "-o".to_string(),
            "merged.o".to_string(),
            "a.o".to_string(),
            "b.o".to_string(),
        ];
        let cfg = parse(&args).expect("two .o -r link");
        assert!(cfg.link_mode);
        assert!(cfg.lto_enabled);
    }

    // Triple 解析覆盖测试 (mips / mips64 / arm 仅解析, 无 codegen 后端)

    use super::{Arch, TargetTriple};

    #[test]
    fn target_triple_parses_mips_linux_gnu() {
        let t = TargetTriple::parse("mips-linux-gnu").expect("mips must parse");
        assert_eq!(t.arch, Arch::Mips);
        assert_eq!(t.vendor, "unknown");
        assert_eq!(t.os, super::Os::Linux);
        assert_eq!(t.abi, super::Abi::Gnu);
        assert!(t.arch.has_backend());
    }

    #[test]
    fn target_triple_parses_mips_unknown_linux_gnu() {
        let t = TargetTriple::parse("mips-unknown-linux-gnu").expect("mips w/ vendor must parse");
        assert_eq!(t.arch, Arch::Mips);
        assert_eq!(t.vendor, "unknown");
        assert!(t.arch.has_backend());
    }

    #[test]
    fn target_triple_parses_mips64_linux_gnuabi64() {
        let t = TargetTriple::parse("mips64-linux-gnuabi64").expect("mips64 must parse");
        assert_eq!(t.arch, Arch::Mips64);
        assert!(t.arch.has_backend());
    }

    #[test]
    fn target_triple_parses_arm_linux_gnueabihf() {
        let t = TargetTriple::parse("arm-linux-gnueabihf").expect("armhf must parse");
        assert_eq!(t.arch, Arch::Arm);
        assert_eq!(t.abi, super::Abi::Gnu);
        assert!(t.arch.has_backend());
    }

    #[test]
    fn target_triple_parses_armv7_alias() {
        let t =
            TargetTriple::parse("armv7-unknown-linux-gnueabihf").expect("armv7 alias must parse");
        assert_eq!(t.arch, Arch::Arm);
        assert_eq!(t.vendor, "unknown");
    }

    #[test]
    fn bare_metal_arm_none_eabi() {
        let t = TargetTriple::parse("arm-none-eabi").expect("arm-none-eabi must parse");
        assert_eq!(t.arch, Arch::Arm);
        assert_eq!(t.vendor, "none");
        assert_eq!(t.os, super::Os::Freestanding);
        assert_eq!(t.abi, super::Abi::Eabi);
    }

    #[test]
    fn bare_metal_arm_none_eabihf() {
        let t = TargetTriple::parse("arm-none-eabihf").expect("arm-none-eabihf must parse");
        assert_eq!(t.arch, Arch::Arm);
        assert_eq!(t.vendor, "none");
        assert_eq!(t.os, super::Os::Freestanding);
        assert_eq!(t.abi, super::Abi::Eabihf);
    }

    #[test]
    fn bare_metal_riscv32_unknown_elf() {
        let t = TargetTriple::parse("riscv32-unknown-elf").expect("riscv32-unknown-elf must parse");
        assert_eq!(t.arch, Arch::RiscV32);
        assert_eq!(t.vendor, "unknown");
        assert_eq!(t.os, super::Os::Freestanding);
        assert_eq!(t.abi, super::Abi::Eabi);
    }

    #[test]
    fn bare_metal_thumbv7m_none_eabi() {
        let t = TargetTriple::parse("thumbv7m-none-eabi").expect("thumbv7m-none-eabi must parse");
        assert_eq!(t.arch, Arch::Arm);
        assert_eq!(t.vendor, "none");
        assert_eq!(t.os, super::Os::Freestanding);
        assert_eq!(t.abi, super::Abi::Eabi);
    }

    #[test]
    fn bare_metal_thumbv7em_none_eabihf() {
        let t =
            TargetTriple::parse("thumbv7em-none-eabihf").expect("thumbv7em-none-eabihf must parse");
        assert_eq!(t.arch, Arch::Arm);
        assert_eq!(t.os, super::Os::Freestanding);
        assert_eq!(t.abi, super::Abi::Eabihf);
    }

    #[test]
    fn has_backend_distinguishes_implemented_vs_parse_only() {
        // 所有已注册后端都是一等支持: 不再有 cargo feature gate
        assert!(Arch::X86_64.has_backend());
        assert!(Arch::AArch64.has_backend());
        assert!(Arch::Arm.has_backend());
        assert!(Arch::RiscV64.has_backend());
        assert!(Arch::Mips.has_backend());
        assert!(Arch::Mips64.has_backend());
        // RiscV32: parsed but no codegen backend (E0399)
        assert!(!Arch::RiscV32.has_backend());
    }

    #[test]
    fn backend_missing_msg_mentions_arch_and_parse_only() {
        // has_backend() 现在全部为 true，backend_missing_msg 不再被调用
        // 但保留测试以验证消息格式
        let msg = Arch::Mips.backend_missing_msg();
        assert!(msg.contains("Mips"));
    }

    #[test]
    fn unknown_arch_is_still_rejected() {
        let err = TargetTriple::parse("powerpc-linux-gnu").expect_err("powerpc is not in our list");
        assert!(err.contains("unknown arch"));
        assert!(err.contains("powerpc"));
    }

    #[test]
    fn too_few_dash_components_is_rejected() {
        let err = TargetTriple::parse("mips").expect_err("single component is invalid");
        assert!(err.contains("bad target"));
    }

    #[test]
    fn dashdash_target_mips_passes_cli_parse() {
        let args = vec![
            "--target".to_string(),
            "mips-linux-gnu".to_string(),
            "-c".to_string(),
            "foo.c".to_string(),
        ];
        let cfg = parse(&args).expect("--target mips must parse at cli level");
        assert_eq!(cfg.target.arch, Arch::Mips);
        assert!(cfg.target.arch.has_backend());
    }

    #[test]
    fn musl_loader_path_x86_64() {
        let t = TargetTriple::parse("x86_64-linux-musl").unwrap();
        assert_eq!(t.musl_loader_path().as_deref(), Some("lib/ld-musl-x86_64.so.1"));
    }

    #[test]
    fn musl_loader_path_aarch64() {
        let t = TargetTriple::parse("aarch64-linux-musl").unwrap();
        assert_eq!(t.musl_loader_path().as_deref(), Some("lib/ld-musl-aarch64.so.1"));
    }

    #[test]
    fn musl_loader_path_riscv64() {
        let t = TargetTriple::parse("riscv64-linux-musl").unwrap();
        assert_eq!(t.musl_loader_path().as_deref(), Some("lib/ld-musl-riscv64.so.1"));
    }

    #[test]
    fn musl_loader_path_arm() {
        let t = TargetTriple::parse("arm-linux-musl").unwrap();
        assert_eq!(t.musl_loader_path().as_deref(), Some("lib/ld-musl-armhf.so.1"));
    }

    #[test]
    fn musl_loader_path_gnu_returns_none() {
        let t = TargetTriple::parse("x86_64-linux-gnu").unwrap();
        assert_eq!(t.musl_loader_path(), None);
    }

    #[test]
    fn musl_loader_path_mips_returns_none() {
        // musl 官方仓库在 mips 上游未提供, 保守返回 None
        let t = TargetTriple::parse("mips-linux-musl").unwrap();
        assert_eq!(t.musl_loader_path(), None);
    }

    #[test]
    fn dashdash_sysroot_passes_cli_parse() {
        let args = vec![
            "--sysroot=/opt/musl-sysroot".to_string(),
            "-c".to_string(),
            "foo.c".to_string(),
        ];
        let cfg = parse(&args).expect("--sysroot must parse at cli level");
        assert_eq!(cfg.sysroot.as_ref().unwrap().to_str().unwrap(), "/opt/musl-sysroot");
    }

    // Response file (@file) tests

    #[test]
    fn tokenize_response_content_basic() {
        use super::tokenize_response_content;
        let tokens = tokenize_response_content("-O2 -c foo.c");
        assert_eq!(tokens, vec!["-O2", "-c", "foo.c"]);
    }

    #[test]
    fn tokenize_response_content_newlines() {
        use super::tokenize_response_content;
        let tokens = tokenize_response_content("-O2\n-c\nfoo.c\n");
        assert_eq!(tokens, vec!["-O2", "-c", "foo.c"]);
    }

    #[test]
    fn tokenize_response_content_double_quotes() {
        use super::tokenize_response_content;
        let tokens = tokenize_response_content(r#"-DMSG="hello world""#);
        assert_eq!(tokens, vec!["-DMSG=hello world"]);
    }

    #[test]
    fn tokenize_response_content_single_quotes() {
        use super::tokenize_response_content;
        let tokens = tokenize_response_content("-DMSG='hello world'");
        assert_eq!(tokens, vec!["-DMSG=hello world"]);
    }

    #[test]
    fn tokenize_response_content_escape_in_double_quotes() {
        use super::tokenize_response_content;
        // `\\` inside double quotes produces literal backslash
        let tokens = tokenize_response_content(r#""path\\to\\file""#);
        assert_eq!(tokens, vec![r#"path\to\file"#]);
    }

    #[test]
    fn tokenize_response_content_escape_t_in_double_quotes() {
        use super::tokenize_response_content;
        // `\t` inside double quotes produces tab character
        let tokens = tokenize_response_content(r#""col1\tcol2""#);
        assert_eq!(tokens, vec!["col1\tcol2"]);
    }

    #[test]
    fn tokenize_response_content_backslash_escape_outside_quotes() {
        use super::tokenize_response_content;
        let tokens = tokenize_response_content(r#"path\ with\ spaces"#);
        assert_eq!(tokens, vec!["path with spaces"]);
    }

    #[test]
    fn tokenize_response_content_comments() {
        use super::tokenize_response_content;
        let tokens = tokenize_response_content("-O2\n# this is a comment\n-c\n");
        assert_eq!(tokens, vec!["-O2", "-c"]);
    }

    #[test]
    fn tokenize_response_content_empty() {
        use super::tokenize_response_content;
        let tokens = tokenize_response_content("");
        assert!(tokens.is_empty());
    }

    #[test]
    fn response_file_basic_expansion() {
        use super::expand_response_files;
        let dir = std::env::temp_dir();
        let rsp = dir.join("dcc-rsp-basic.txt");
        std::fs::write(&rsp, "-O2\n-c\n").unwrap();
        let args = vec!["@".to_string() + rsp.to_str().unwrap(), "foo.c".to_string()];
        let expanded = expand_response_files(&args).unwrap();
        assert_eq!(expanded, vec!["-O2", "-c", "foo.c"]);
        let _ = std::fs::remove_file(&rsp);
    }

    #[test]
    fn response_file_missing_file_errors() {
        use super::expand_response_files;
        let args = vec!["@/nonexistent/dcc-rsp-missing.txt".to_string()];
        let err = expand_response_files(&args).unwrap_err();
        assert!(err.msg.contains("cannot read response file"));
    }

    #[test]
    fn response_file_nested_expansion() {
        use super::expand_response_files;
        let dir = std::env::temp_dir();
        let inner = dir.join("dcc-rsp-inner.txt");
        let outer = dir.join("dcc-rsp-outer.txt");
        std::fs::write(&inner, "-c\n").unwrap();
        std::fs::write(&outer, format!("-O2\n@{}\n", inner.display())).unwrap();
        let args = vec![
            "@".to_string() + outer.to_str().unwrap(),
            "foo.c".to_string(),
        ];
        let expanded = expand_response_files(&args).unwrap();
        assert_eq!(expanded, vec!["-O2", "-c", "foo.c"]);
        let _ = std::fs::remove_file(&inner);
        let _ = std::fs::remove_file(&outer);
    }

    #[test]
    fn response_file_bare_at_preserved() {
        use super::expand_response_files;
        let args = vec!["@".to_string()];
        let expanded = expand_response_files(&args).unwrap();
        assert_eq!(expanded, vec!["@"]);
    }

    #[test]
    fn response_file_full_parse_integration() {
        let dir = std::env::temp_dir();
        let src = dir.join(format!("dcc-rsp-integ-{}.c", std::process::id()));
        let rsp = dir.join(format!("dcc-rsp-integ-{}.rsp", std::process::id()));
        std::fs::write(&src, "int main(void) { return 0; }\n").unwrap();
        std::fs::write(&rsp, format!("-fsyntax-only\n{}\n", src.display())).unwrap();
        let args = vec!["@".to_string() + rsp.to_str().unwrap()];
        let cfg = parse(&args).expect("response file should parse");
        assert!(cfg.syntax_only);
        assert_eq!(cfg.inputs, vec![src.clone()]);
        let _ = std::fs::remove_file(&src);
        let _ = std::fs::remove_file(&rsp);
    }

    // Line continuation and escape sequence tests

    #[test]
    fn tokenize_response_line_continuation_unix() {
        use super::tokenize_response_content;
        // `\` + `\n` joins lines: "-O2\\\n-c" becomes "-O2-c"
        let tokens = tokenize_response_content(
            "-O2\\
-c",
        );
        assert_eq!(tokens, vec!["-O2-c"]);
    }

    #[test]
    fn tokenize_response_line_continuation_mid_arg() {
        use super::tokenize_response_content;
        // Line continuation within a single argument
        let tokens = tokenize_response_content(
            "-DFOO=\\
BAR",
        );
        assert_eq!(tokens, vec!["-DFOO=BAR"]);
    }

    #[test]
    fn tokenize_response_line_continuation_windows() {
        use super::tokenize_response_content;
        // `\` + `\r\n` (Windows line ending) joins lines
        let input = "-O2\\\r\n-c";
        let tokens = tokenize_response_content(input);
        assert_eq!(tokens, vec!["-O2-c"]);
    }

    #[test]
    fn tokenize_response_escape_n_in_quotes() {
        use super::tokenize_response_content;
        let tokens = tokenize_response_content(r#""line1\nline2""#);
        assert_eq!(tokens, vec!["line1\nline2"]);
    }

    #[test]
    fn tokenize_response_escape_t_in_quotes() {
        use super::tokenize_response_content;
        let tokens = tokenize_response_content(r#""col1\tcol2""#);
        assert_eq!(tokens, vec!["col1\tcol2"]);
    }

    #[test]
    fn tokenize_response_escape_outside_quotes() {
        use super::tokenize_response_content;
        // \n outside quotes produces a newline char embedded in the token
        let tokens = tokenize_response_content("path\\nname");
        assert_eq!(tokens, vec!["path\nname"]);
    }

    #[test]
    fn preprocess_line_continuations_no_change() {
        use super::preprocess_line_continuations;
        let input = "-O2 -c foo.c";
        assert_eq!(preprocess_line_continuations(input), input);
    }

    #[test]
    fn preprocess_line_continuations_backslash_not_at_eol() {
        use super::preprocess_line_continuations;
        // `\` followed by space is NOT a line continuation
        let input = "path\\ to";
        assert_eq!(preprocess_line_continuations(input), input);
    }

    // Pipe input/output (@file) tests

    #[test]
    fn dash_input_is_accepted() {
        let args = vec!["-c".to_string(), "-".to_string()];
        let cfg = parse(&args).expect("- c - should parse");
        assert_eq!(cfg.inputs, vec![PathBuf::from("-")]);
        assert!(cfg.relocatable);
    }

    #[test]
    fn dash_input_default_output_is_a_o() {
        let args = vec!["-c".to_string(), "-".to_string()];
        let cfg = parse(&args).expect("-c - should parse");
        assert_eq!(cfg.output, PathBuf::from("a.o"));
    }

    #[test]
    fn dash_input_asm_default_output_is_a_s() {
        let args = vec!["-S".to_string(), "-".to_string()];
        let cfg = parse(&args).expect("-S - should parse");
        assert_eq!(cfg.output, PathBuf::from("a.s"));
    }

    #[test]
    fn output_dash_is_accepted() {
        let args = vec![
            "-c".to_string(),
            "-o".to_string(),
            "-".to_string(),
            "-".to_string(),
        ];
        let cfg = parse(&args).expect("-c -o - - should parse");
        assert_eq!(cfg.output, PathBuf::from("-"));
        assert!(cfg.output_explicit);
    }

    // ARM instruction mode tests

    #[test]
    fn mthumb_sets_thumb_mode() {
        let args = vec![
            "-c".to_string(),
            "-mthumb".to_string(),
            "test.c".to_string(),
        ];
        let cfg = parse(&args).expect("-mthumb should parse");
        assert_eq!(cfg.arm_instruction_mode, super::ArmInstructionMode::Thumb);
    }

    #[test]
    fn marm_sets_arm_mode() {
        let args = vec!["-c".to_string(), "-marm".to_string(), "test.c".to_string()];
        let cfg = parse(&args).expect("-marm should parse");
        assert_eq!(cfg.arm_instruction_mode, super::ArmInstructionMode::Arm);
    }

    #[test]
    fn default_arm_mode_is_arm() {
        let args = vec!["-c".to_string(), "test.c".to_string()];
        let cfg = parse(&args).expect("default should parse");
        assert_eq!(cfg.arm_instruction_mode, super::ArmInstructionMode::Arm);
    }

    // Float ABI tests

    #[test]
    fn mfloat_abi_soft() {
        let args = vec![
            "-c".to_string(),
            "-mfloat-abi=soft".to_string(),
            "test.c".to_string(),
        ];
        let cfg = parse(&args).expect("-mfloat-abi=soft should parse");
        assert_eq!(cfg.float_abi, super::FloatAbi::Soft);
    }

    #[test]
    fn mfloat_abi_softfp() {
        let args = vec![
            "-c".to_string(),
            "-mfloat-abi=softfp".to_string(),
            "test.c".to_string(),
        ];
        let cfg = parse(&args).expect("-mfloat-abi=softfp should parse");
        assert_eq!(cfg.float_abi, super::FloatAbi::SoftFp);
    }

    #[test]
    fn mfloat_abi_hard() {
        let args = vec![
            "-c".to_string(),
            "-mfloat-abi=hard".to_string(),
            "test.c".to_string(),
        ];
        let cfg = parse(&args).expect("-mfloat-abi=hard should parse");
        assert_eq!(cfg.float_abi, super::FloatAbi::Hard);
    }

    #[test]
    fn default_float_abi_is_soft() {
        let args = vec!["-c".to_string(), "test.c".to_string()];
        let cfg = parse(&args).expect("default should parse");
        assert_eq!(cfg.float_abi, super::FloatAbi::Soft);
    }

    // Data sections and specs tests

    #[test]
    fn fdata_sections_enables_data_sections() {
        let args = vec![
            "-c".to_string(),
            "-fdata-sections".to_string(),
            "test.c".to_string(),
        ];
        let cfg = parse(&args).expect("-fdata-sections should parse");
        assert!(cfg.data_sections);
    }

    #[test]
    fn fno_data_sections_disables_data_sections() {
        let args = vec![
            "-c".to_string(),
            "-fdata-sections".to_string(),
            "-fno-data-sections".to_string(),
            "test.c".to_string(),
        ];
        let cfg = parse(&args).expect("-fno-data-sections should parse");
        assert!(!cfg.data_sections);
    }

    #[test]
    fn specs_nano_specs_parsed() {
        let args = vec![
            "-c".to_string(),
            "-specs=nano.specs".to_string(),
            "test.c".to_string(),
        ];
        let cfg = parse(&args).expect("-specs=nano.specs should parse");
        assert_eq!(cfg.specs.as_deref(), Some("nano.specs"));
    }

    #[test]
    fn default_data_sections_is_false() {
        let args = vec!["-c".to_string(), "test.c".to_string()];
        let cfg = parse(&args).expect("default should parse");
        assert!(!cfg.data_sections);
        assert!(cfg.specs.is_none());
    }

    // Size optimization tests

    #[test]
    fn os_enables_size_opt() {
        let args = vec!["-c".to_string(), "-Os".to_string(), "test.c".to_string()];
        let cfg = parse(&args).expect("-Os should parse");
        assert!(cfg.size_opt);
        assert_eq!(cfg.opt, 2); // -Os is based on O2
    }

    #[test]
    fn default_size_opt_is_false() {
        let args = vec!["-c".to_string(), "-O2".to_string(), "test.c".to_string()];
        let cfg = parse(&args).expect("-O2 should parse");
        assert!(!cfg.size_opt);
        assert_eq!(cfg.opt, 2);
    }

    // gc-sections tests

    #[test]
    fn wl_gc_sections_enables_gc() {
        let args = vec!["-Wl,--gc-sections".to_string(), "test.o".to_string()];
        let cfg = parse(&args).expect("-Wl,--gc-sections should parse");
        assert!(cfg.gc_sections);
    }

    #[test]
    fn auto_gc_sections_with_function_and_data_sections() {
        let args = vec![
            "-c".to_string(),
            "-ffunction-sections".to_string(),
            "-fdata-sections".to_string(),
            "test.c".to_string(),
        ];
        let cfg = parse(&args).expect("should parse");
        assert!(cfg.function_sections);
        assert!(cfg.data_sections);
        assert!(cfg.gc_sections); // auto-enabled
    }

    #[test]
    fn no_gc_sections_without_both_sections() {
        let args = vec![
            "-c".to_string(),
            "-ffunction-sections".to_string(),
            "test.c".to_string(),
        ];
        let cfg = parse(&args).expect("should parse");
        assert!(cfg.function_sections);
        assert!(!cfg.data_sections);
        assert!(!cfg.gc_sections); // not auto-enabled
    }

    // Output format tests

    #[test]
    fn output_format_binary() {
        let args = vec!["--output-format=binary".to_string(), "test.o".to_string()];
        let cfg = parse(&args).expect("--output-format=binary should parse");
        assert_eq!(cfg.output_format, crate::output_format::OutputFormat::Binary);
    }

    #[test]
    fn output_format_ihex() {
        let args = vec!["--output-format=ihex".to_string(), "test.o".to_string()];
        let cfg = parse(&args).expect("--output-format=ihex should parse");
        assert_eq!(cfg.output_format, crate::output_format::OutputFormat::IntelHex);
    }

    #[test]
    fn output_format_hex_alias() {
        let args = vec!["--output-format=hex".to_string(), "test.o".to_string()];
        let cfg = parse(&args).expect("--output-format=hex should parse");
        assert_eq!(cfg.output_format, crate::output_format::OutputFormat::IntelHex);
    }

    #[test]
    fn default_output_format_is_elf() {
        let args = vec!["-c".to_string(), "test.c".to_string()];
        let cfg = parse(&args).expect("default should parse");
        assert_eq!(cfg.output_format, crate::output_format::OutputFormat::Elf);
    }
}
