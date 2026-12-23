// src/sanitizer.rs - KASAN/UBSAN/KCSAN/KCOV/Fuzzer/MSAN/DFSan/CFI 完整插桩
//
// 设计:
// - AST 层在 driver 的优化管线之后、`ir::resync` 之前调用 `instrument_program`
//   （与 GCC/Clang 的 sancov_pass 位置一致：插桩点不得挡住常量折叠/DCE）。
// - 工具函数 `instrument_program(prog, flags)` 暴露给 driver;
//   元数据由 codegen 写到 `.discard.dcc.san_info` 节（`.discard.` 前缀让内核
//   链接脚本的 `/DISCARD/` 收走它，避免 `--orphan-handling=error` 下链接失败）。
// - 插桩策略:
//   * 内存访问 (load/store): 在 AST 表达式层用 `Expr::Comma` 把
//     指向 `__asan_load1/2/4/8/16` / `__asan_store1/2/4/8/16` 的
//     调用包在实际访存表达式之前,运行期由 sanitizer 运行时校验
//     shadow 字节。
//   * UB (除零 / 移位 / 整数溢出): 用 `Expr::Comma` 在表达式之前
//     插入 `__ubsan_handle_divrem_overflow` /
//     `__ubsan_handle_shift_out_of_bounds` /
//     `__ubsan_handle_add/sub/mul/negate_overflow` 之一。
//   * Thread sanitizer: user-mode `-fsanitize=thread` emits libtsan-compatible
//     `__tsan_*` callbacks; `kernel-kcsan` keeps kernel `__kcsan_*` callbacks.
//   * Memory sanitizer (MSAN): `-fsanitize=memory` emits `__msan_check_load_N`
//     / `__msan_check_store_N` on memory accesses to detect use of
//     uninitialized values; `__msan_func_entry` at each function prologue.
//   * DataFlow sanitizer (DFSan): `-fsanitize=dataflow` emits
//     `__dfsan_load_label_N` / `__dfsan_store_label_N` for taint label
//     propagation through memory operations.
//   * Control Flow Integrity (CFI): `-fsanitize=cfi-icall` etc. emit
//     `__cfi_check(callee, type_hash)` before indirect calls to verify
//     target function signature matches expected type.
//   * KCOV/Fuzzer: 边覆盖使用每函数 guard 计数器 (`uint32_t __dcc_cov_guards[N]`),
//     入口 + 每个块开始 emit `__sanitizer_cov_trace_pc_guard(guard_idx)`;
//     比较回调使用 `__sanitizer_cov_trace_cmp1/2/4/8(arg0, arg1)`;
//     switch 调度使用 `__sanitizer_cov_trace_switch(arg, cases[0..N])`。
// - 运行时库: 用户态 address / undefined / thread / memory / dataflow / cfi
//   覆盖由 driver 在最终链接阶段自动追加 sanitizer runtime；`-c` / `-S`
//   仍只留下可重定位 runtime 调用。内核模式 sanitizer 不链接宿主库。
// - 选通: KASAN/UBSAN/KCSAN 完全禁用时不插入;部分启用时仅插入对应调用。
// - no_sanitize: 函数级 `__attribute__((no_sanitize("address")))` 等会
//   关闭对应 sanitizer 通道。

use crate::ast::TyBox;
use crate::ast::{
    ArraySize, BinOp, Block, BlockItem, Decl, Designator, Expr, Field, FuncDecl, Ident, InitItem,
    Program, QualType, Stmt, Type, UnOp, VarDecl,
};
use crate::cli::{Arch, CliError};
use crate::diagnostics::Span;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// 启用的 sanitizer 标志 (与 GCC `-fsanitize=*` 子集对应)。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SanitizerFlags {
    /// `-fsanitize=address` / `kernel-address`
    pub kasan: bool,
    /// `-fsanitize=kernel-address` (内核模式, 使用不同的 shadow 基址)
    pub kernel_mode: bool,
    /// `-fsanitize=hwaddress` (ARM MTE 标签)
    pub hwasan: bool,
    /// `-fsanitize=undefined`
    pub ubsan: bool,
    /// 逐检查的 UBSan 子集（位掩码，见 [`UBSAN_CHECK_SHIFT`] 一族）。
    ///
    /// 为什么必须逐项记：`scripts/Makefile.ubsan` 是按 `CONFIG_UBSAN_*` **一项一条**
    /// 递旗标的（`-fsanitize=shift` / `-fsanitize=bool` / `-fsanitize=enum`），而 gcc 对
    /// `-fsanitize=shift` 只发 `shift_out_of_bounds`。以前 `shift` 直接置 `ubsan = true`
    /// （= 全家），于是每次 `p->m` 成员访问都多出一对 `__ubsan_handle_type_mismatch_v1`
    /// 调用（null + 对齐），而内核 `CONFIG_UBSAN_ALIGNMENT=n` 时 gcc 一条都不发。
    ///
    /// 后果不止是体积：`&静态对象.成员` 这种**本来没有内存访问**的地址表达式被包成
    /// `(ptr == 0 ? handler(0) : 0, …)` 之后就不再是编译期常量 —— 内联把它落进
    /// `__inlN$_x` 临时量，`asm goto` 的 `"i"` 约束当场折不出来（实测 `init/main.c`
    /// 9 条 `arch/x86/include/asm/jump_label.h:37` E0311，全是 `pr_debug()` 的
    /// `static_branch_unlikely(&descriptor.key.dd_key_false)`）。
    pub ubsan_checks: u32,
    /// `-fsanitize=thread` / `kernel-kcsan`
    pub kcsan: bool,
    /// `-fsanitize-coverage` (trace-pc / trace-pc-guard)
    pub kcov: bool,
    /// `-fsanitize-coverage=trace-cmp` compare callbacks.
    pub cov_trace_cmp: bool,
    /// `-fsanitize-coverage=trace-switch` switch callbacks.
    pub cov_trace_switch: bool,
    /// `-fsanitize-coverage=8bit-counters` counter init callbacks.
    pub cov_8bit_counters: bool,
    /// `-fsanitize-coverage=trace-pc-guard`：每边一个 `unsigned int` guard 计数器。
    ///
    /// 与 `kcov`（`trace-pc`：每块一次 `__sanitizer_cov_trace_pc()`）必须是两回事：
    /// gcc/clang 在 `trace-pc` 下**不发** guard 数组，而 dcc 的 guard 数组是往函数体里
    /// 插一条 `static unsigned int __dcc_cov_guards_N[16]` 声明 —— 静态局部声明会让
    /// `body_is_splicable` 判「体不可整体搬移」，于是所有 `__always_inline` 助手都不再
    /// 展开。实测 allmodconfig 里 13/39 个 TU 因此编不过：`arch_static_branch()` 留在
    /// 外联副本里，`"i"(key)` 拿不到常量 ⇒ `impossible constraint in 'asm'`。内核
    /// `CONFIG_KCOV` 用的正是 `-fsanitize-coverage=trace-pc`。
    pub cov_trace_pc_guard: bool,
    /// `-fsanitize-coverage=pc-table` PC table init callbacks.
    pub cov_pc_table: bool,
    /// `-fsanitize-coverage=stack-depth` (clang，内核 KSTACK_ERASE)：
    /// 帧大小 >= `cov_stack_depth_min` 的函数在序言后调
    /// `__sanitizer_cov_stack_depth()`。与 `kcov` 相互独立：开它不意味着开边覆盖。
    pub cov_stack_depth: bool,
    /// `-fsanitize-coverage-stack-depth-callback-min=N`：上面那个帧大小阈值。
    /// 只有 `cov_stack_depth` 为真时参与判据。
    pub cov_stack_depth_min: u32,
    /// `-fsanitize=fuzzer` (san-coverage + compare + switch)
    pub fuzzer: bool,
    /// `-fsanitize=memory` (MemorySanitizer — uninitialized memory detection)
    pub msan: bool,
    /// `-fsanitize=dataflow` (DataFlowSanitizer — taint / label tracking)
    pub dfsan: bool,
    /// `-fsanitize=cfi-icall` (indirect call type check)
    pub cfi_icall: bool,
    /// `-fsanitize=cfi-vcall` (virtual call type check)
    pub cfi_vcall: bool,
    /// `-fsanitize=cfi-nvcall` (non-virtual call type check)
    pub cfi_nvcall: bool,
    /// `-fsanitize=cfi-derived-cast` (derived cast type check)
    pub cfi_derived_cast: bool,
    /// `-fsanitize=cfi-unrelated-cast` (unrelated cast type check)
    pub cfi_unrelated_cast: bool,
    /// `-fsanitize=cfi-mfcall` (member function call type check)
    pub cfi_mfcall: bool,
    /// GCC/Clang 认得、但 dcc **当前没有对应插桩**的 `-fsanitize=<check>` 子项。
    ///
    /// 为什么要单独记：这些名字是标准拼写，拒绝它们就等于让内核构建直接断掉
    /// ——`scripts/Makefile.ubsan` 按 `CONFIG_UBSAN_BOOL`/`CONFIG_UBSAN_ENUM`/
    /// `CONFIG_UBSAN_ARRAY_BOUNDS` 无条件递过来 `-fsanitize=bool` 等（这几项不像
    /// `UBSAN_BOUNDS_STRICT` 那样有 `cc-option` 探测可退），报「不认识的 sanitizer」
    /// 会把每个 TU 砸在命令行上。但它们也不能默默假装支持：那个位就是
    /// 「收下了、没插桩」的账，`cli.rs` 把 `accepted_only_note()` 当警告发出去。
    ///
    /// 不能把它们映射到 `ubsan`：dcc 的 UBSan 只有一个开关（一开就是全家），
    /// 而配置只要 bool/enum 这两类检查 —— 多插的 `type_mismatch`/`alignment` 检查会
    /// 改掉内核运行期行为（而 `CONFIG_UBSAN_ALIGNMENT=n` 时 gcc 根本不发它们）。
    pub ubsan_accepted_only: u32,
    /// 目标环境是 Linux 内核（命令行出现 `-D__KERNEL__`）。
    ///
    /// 只用于「内核根本没实现的 handler」这一类**发射决策**：内核
    /// `lib/ubsan.h` 里没有 `__ubsan_handle_float_cast_overflow` /
    /// `__ubsan_handle_vla_bound_not_positive`，`-fsanitize=undefined` 若把它们
    /// 发出来，链接期就是 undefined reference；而它们的元数据 ABI 也只在
    /// userspace libubsan 里才有。内核会认的通道（shift/divrem/溢出/type_mismatch）
    /// 仍按内核 ABI 正常发射。
    pub kernel_abi: bool,
}

// `ubsan_accepted_only` 的位定义（一个检查一位）。
// bounds 一族不在表里：它们直接保持「不支持」报错，让 Kconfig 的 `cc-option` 探测
// 把 `CONFIG_UBSAN_BOUNDS` 关掉（见 `apply_sanitize_name` 的 ②）。
pub const UBSAN_ONLY_BOOL: u32 = 1 << 0;
pub const UBSAN_ONLY_ENUM: u32 = 1 << 1;

// `ubsan_checks` 的位定义：一个 `-fsanitize=<check>` 一位，与
// `-fsanitize=undefined` 的「全家」区分开。
/// `-fsanitize=shift` → `__ubsan_handle_shift_out_of_bounds`
pub const UBSAN_CHECK_SHIFT: u32 = 1 << 0;
/// `-fsanitize=integer-divide-by-zero` → `__ubsan_handle_divrem_overflow`
pub const UBSAN_CHECK_DIVREM: u32 = 1 << 1;
/// `-fsanitize=signed-integer-overflow` → add/sub/mul/neg 溢出
pub const UBSAN_CHECK_SIGNED_OVERFLOW: u32 = 1 << 2;
/// `-fsanitize=float-cast-overflow`
pub const UBSAN_CHECK_FLOAT_CAST: u32 = 1 << 3;
/// `-fsanitize=vla-bound`
pub const UBSAN_CHECK_VLA_BOUND: u32 = 1 << 4;
/// `-fsanitize=null` / `alignment` / `object-size` → `__ubsan_handle_type_mismatch_v1`
pub const UBSAN_CHECK_TYPE_MISMATCH: u32 = 1 << 5;
/// `-fsanitize=undefined` 展开成的全集。
pub const UBSAN_CHECK_ALL: u32 = UBSAN_CHECK_SHIFT
    | UBSAN_CHECK_DIVREM
    | UBSAN_CHECK_SIGNED_OVERFLOW
    | UBSAN_CHECK_FLOAT_CAST
    | UBSAN_CHECK_VLA_BOUND
    | UBSAN_CHECK_TYPE_MISMATCH;

/// 位 → 可读的检查名（按固定顺序，给警告用）。
const UBSAN_ONLY_NAMES: &[(u32, &str)] = &[(UBSAN_ONLY_BOOL, "bool"), (UBSAN_ONLY_ENUM, "enum")];

impl SanitizerFlags {
    /// 从 `-fsanitize=*` / `-fsanitize-coverage` 等 CLI 字符串解析。
    /// 接受 `addr,undefined` 形式与 `kernel-*` / `hwaddress` 变体。
    pub fn from_args(args: &[String]) -> Result<Self, CliError> {
        let mut f = Self::default();
        for a in args {
            // 内核构建的可靠判据：kbuild 必然传 `-D__KERNEL__`。只影响
            // 「内核没有实现、发出去只会留下 undefined reference」的通道。
            if a == "-D__KERNEL__" || a.starts_with("-D__KERNEL__=") {
                f.kernel_abi = true;
            }
            Self::apply_flag(a, &mut f)?;
        }
        Ok(f)
    }

    fn apply_flag(arg: &str, f: &mut Self) -> Result<(), CliError> {
        if let Some(rest) = arg.strip_prefix("-fsanitize=") {
            for part in rest.split(',') {
                Self::apply_sanitize_name(part.trim(), f)?;
            }
            return Ok(());
        }
        if let Some(rest) = arg.strip_prefix("-fsanitize-coverage=") {
            for part in rest.split(',') {
                Self::apply_coverage_name(part.trim(), f)?;
            }
            return Ok(());
        }
        // `-fno-sanitize-coverage=<name>[,<name>]`：逐项关。内核
        // `CFLAGS_kstack_erase.o += $(DISABLE_KSTACK_ERASE)` 就是用它把
        // stack-depth 回调从 kstack_erase.o 自己身上拿掉（否则自递归）。
        if let Some(rest) = arg.strip_prefix("-fno-sanitize-coverage=") {
            for part in rest.split(',') {
                if part.trim() == "stack-depth" {
                    f.cov_stack_depth = false;
                }
            }
            return Ok(());
        }
        // clang 的私有拼写：只给阈值、不开边覆盖。Kconfig 的
        // `cc-option,-fsanitize-coverage-stack-depth-callback-min=1` 探针靠它能过。
        if let Some(rest) = arg.strip_prefix("-fsanitize-coverage-stack-depth-callback-min=") {
            f.cov_stack_depth = true;
            f.cov_stack_depth_min = rest.trim().parse().unwrap_or(100);
            return Ok(());
        }
        if arg == "-fsanitize-coverage" {
            f.kcov = true;
        }
        Ok(())
    }

    fn apply_coverage_name(name: &str, f: &mut Self) -> Result<(), CliError> {
        match name {
            "trace-pc" => f.kcov = true,
            "trace-pc-guard" => {
                f.kcov = true;
                f.cov_trace_pc_guard = true;
            },
            "coverage" => f.kcov = true,
            "trace-cmp" => {
                f.kcov = true;
                f.cov_trace_cmp = true;
            },
            "trace-switch" => {
                f.kcov = true;
                f.cov_trace_switch = true;
            },
            "8bit-counters" => {
                f.kcov = true;
                f.cov_8bit_counters = true;
            },
            "pc-table" => {
                f.kcov = true;
                f.cov_pc_table = true;
            },
            // 只开「帧大小回调」，不碰边覆盖：它是 KSTACK_ERASE 的插桩方式。
            "stack-depth" => f.cov_stack_depth = true,
            "" => {},
            _ => return Err(CliError::new(&format!("unsupported sanitizer coverage: {}", name))),
        }
        Ok(())
    }

    fn apply_sanitize_name(name: &str, f: &mut Self) -> Result<(), CliError> {
        match name {
            "address" => f.kasan = true,
            "kernel-address" => {
                f.kasan = true;
                f.kernel_mode = true;
            },
            "hwaddress" => f.hwasan = true,
            "kernel-hwaddress" => {
                f.hwasan = true;
                f.kernel_mode = true;
            },
            "undefined" => f.ubsan = true,
            "thread" => f.kcsan = true,
            "kernel-kcsan" => {
                f.kcsan = true;
                f.kernel_mode = true;
            },
            "memory" => f.msan = true,
            "dataflow" => f.dfsan = true,
            "cfi" => {
                f.cfi_icall = true;
                f.cfi_vcall = true;
                f.cfi_nvcall = true;
                f.cfi_derived_cast = true;
                f.cfi_unrelated_cast = true;
                f.cfi_mfcall = true;
            },
            "cfi-icall" => f.cfi_icall = true,
            "cfi-vcall" => f.cfi_vcall = true,
            "cfi-nvcall" => f.cfi_nvcall = true,
            "cfi-derived-cast" => f.cfi_derived_cast = true,
            "cfi-unrelated-cast" => f.cfi_unrelated_cast = true,
            "cfi-mfcall" => f.cfi_mfcall = true,
            "fuzzer" => {
                f.fuzzer = true;
                f.kcov = true;
                f.cov_trace_cmp = true;
                f.cov_trace_switch = true;
            },
            "coverage" | "trace-pc" => f.kcov = true,
            "trace-pc-guard" => {
                f.kcov = true;
                f.cov_trace_pc_guard = true;
            },
            // GCC/Clang 的 UBSan 子项分三类处理：
            // ① `bool`/`enum` 只记位 + 警告：内核 `lib/Kconfig.ubsan` 里这两项**没有**
            //   `cc-option` 探测可退（`config UBSAN_BOOL default y`），报不支持就是每个 TU
            //   碎在命令行上；但也不能直接映射到 `ubsan` —— dcc 的 UBSan 只有一个开关，一开
            //   就是 type_mismatch/alignment 全家，那是配置没要的运行期行为改变。
            // ② bounds 一族故意继续报错：`CC_HAS_UBSAN_ARRAY_BOUNDS`/
            //   `CC_HAS_UBSAN_BOUNDS_STRICT` 就是 `def_bool $(cc-option,...)`，拒绝让探测
            //   回答「不支持」，Kconfig 自己会把 `UBSAN_BOUNDS` 关掉（它的 `depends on` 就
            //   是那两个 CC_HAS_*），旗标根本不会到达真编译 —— 这正是 Kconfig 设计好的退路，
            //   比「假装支持但什么都不做」诚实。
            // ③ dcc 现有插桩能对应上的那几类 → `ubsan`。
            "undefined" => {
                f.ubsan = true;
                f.ubsan_checks = UBSAN_CHECK_ALL;
            },
            "bool" => f.ubsan_accepted_only |= UBSAN_ONLY_BOOL,
            "enum" => f.ubsan_accepted_only |= UBSAN_ONLY_ENUM,
            "shift" => {
                f.ubsan = true;
                f.ubsan_checks |= UBSAN_CHECK_SHIFT;
            },
            "integer-divide-by-zero" | "division-by-zero" => {
                f.ubsan = true;
                f.ubsan_checks |= UBSAN_CHECK_DIVREM;
            },
            "signed-integer-overflow" | "unsigned-integer-overflow" => {
                f.ubsan = true;
                f.ubsan_checks |= UBSAN_CHECK_SIGNED_OVERFLOW;
            },
            "float-cast-overflow" => {
                f.ubsan = true;
                f.ubsan_checks |= UBSAN_CHECK_FLOAT_CAST;
            },
            "vla-bound" => {
                f.ubsan = true;
                f.ubsan_checks |= UBSAN_CHECK_VLA_BOUND;
            },
            "null" | "null-check" | "alignment" | "misaligned-access" | "object-size" => {
                f.ubsan = true;
                f.ubsan_checks |= UBSAN_CHECK_TYPE_MISMATCH;
            },
            // dcc 没有对应插桩的子项：收下、不插桩（与上面的 `ubsan` 闸门区分）。
            "unreachable" | "return" | "return-type" | "builtin" | "vptr" | "function"
            | "pointer-overflow" => {},
            _ => return Err(CliError::new(&format!("unsupported sanitizer: {}", name))),
        }
        Ok(())
    }

    /// 是否启用了任何 sanitizer。
    pub fn any(&self) -> bool {
        self.kasan
            || self.hwasan
            || self.ubsan
            || self.kcsan
            || self.kcov
            || self.cov_trace_cmp
            || self.cov_trace_switch
            || self.cov_8bit_counters
            || self.cov_pc_table
            || self.fuzzer
            || self.msan
            || self.dfsan
            || self.any_cfi()
    }

    /// 「收下了但没插桩」的 UBSan 子项 → 一行可读名单；没这类项时返回 `None`。
    ///
    /// `cli.rs` 把它当警告发：不能只到运行期才发现「配置要的边界检查其实没做」。
    pub fn accepted_only_note(&self) -> Option<String> {
        if self.ubsan_accepted_only == 0 {
            return None;
        }
        let names: Vec<&str> = UBSAN_ONLY_NAMES
            .iter()
            .filter(|(bit, _)| self.ubsan_accepted_only & bit != 0)
            .map(|(_, name)| *name)
            .collect();
        Some(names.join(", "))
    }

    /// TU 级 init 是否需要在首个函数前插入。
    pub fn needs_tu_init(&self) -> bool {
        self.kasan
            || self.hwasan
            || self.ubsan
            || self.kcsan
            || self.cov_8bit_counters
            || self.cov_pc_table
            || self.msan
    }

    /// KASAN / HWASAN load/store 检查。
    pub fn needs_load_store_check(&self) -> bool {
        self.kasan || self.hwasan
    }

    /// 比较回调 (trace-cmp / fuzzer)。
    pub fn needs_compare_trace(&self) -> bool {
        self.cov_trace_cmp || self.fuzzer
    }

    /// switch 调度 trace。
    pub fn needs_switch_trace(&self) -> bool {
        self.cov_trace_switch || self.fuzzer
    }

    /// 边覆盖 guard 计数器 (trace-pc-guard)。
    ///
    /// `kcov` 单独不再进来：理由见 `cov_trace_pc_guard` 字段注释（guard 数组的静态
    /// 局部声明会把 `__always_inline` 的体内联全灭）。`fuzzer`/`8bit-counters`/`pc-table`
    /// 确实需要每边计数器，保持原样。
    pub fn needs_edge_coverage(&self) -> bool {
        self.cov_trace_pc_guard || self.cov_8bit_counters || self.cov_pc_table || self.fuzzer
    }

    /// KCSAN 内存访问 watchpoint。
    pub fn needs_kcsan_check(&self) -> bool {
        self.kcsan
    }

    /// UBSAN 任意通道。
    pub fn needs_ubsan(&self) -> bool {
        self.ubsan
    }

    /// 某一项 UBSan 检查是否启用（逐位判）。
    ///
    /// `ubsan_checks == 0` 且 `ubsan == true` 的口径是「全家」：`-fsanitize=undefined`
    /// 现在会显式写 [`UBSAN_CHECK_ALL`]，但测试与旧构造路径只置 `ubsan: true`，
    /// 那种写法历来就是「全开」，这里保持它的原义，不另造一套规则。
    fn ubsan_check(&self, bit: u32) -> bool {
        self.ubsan && (self.ubsan_checks == 0 || self.ubsan_checks & bit != 0)
    }

    /// `-fsanitize=shift`：移位越界检查。
    pub fn needs_ubsan_shift(&self) -> bool {
        self.ubsan_check(UBSAN_CHECK_SHIFT)
    }

    /// `-fsanitize=integer-divide-by-zero`：除/模零检查。
    pub fn needs_ubsan_divrem(&self) -> bool {
        self.ubsan_check(UBSAN_CHECK_DIVREM)
    }

    /// `-fsanitize=signed-integer-overflow`：带符号溢出（add/sub/mul/neg）。
    pub fn needs_ubsan_signed_overflow(&self) -> bool {
        self.ubsan_check(UBSAN_CHECK_SIGNED_OVERFLOW)
    }

    /// `-fsanitize=float-cast-overflow`：浮点转整数溢出。
    pub fn needs_ubsan_float_cast(&self) -> bool {
        self.ubsan_check(UBSAN_CHECK_FLOAT_CAST)
    }

    /// `-fsanitize=vla-bound`：VLA 边界非正。
    pub fn needs_ubsan_vla_bound(&self) -> bool {
        self.ubsan_check(UBSAN_CHECK_VLA_BOUND)
    }

    /// `-fsanitize=null`/`alignment`/`object-size`：解引用/成员访问的 null 与对齐检查。
    ///
    /// 内核只开 `-fsanitize=shift`（
    /// `CONFIG_UBSAN_ALIGNMENT`/`CONFIG_UBSAN_LOCAL_BOUNDS` 默认全关），这一项就必须是
    /// 「只有显式写了 null/alignment/undefined 才插」：否则 `pr_debug()` 那一族
    /// `&静态对象.成员` 会多出一对 handler 调用，把跳转表条目的 `"i"` 常量弄没。
    pub fn needs_ubsan_type_mismatch(&self) -> bool {
        self.ubsan_check(UBSAN_CHECK_TYPE_MISMATCH)
    }

    /// MSAN 未初始化内存检查。
    pub fn needs_msan_check(&self) -> bool {
        self.msan
    }

    /// DFSan 标签传播。
    pub fn needs_dfsan_check(&self) -> bool {
        self.dfsan
    }

    /// 任何 CFI 子通道启用。
    pub fn any_cfi(&self) -> bool {
        self.cfi_icall
            || self.cfi_vcall
            || self.cfi_nvcall
            || self.cfi_derived_cast
            || self.cfi_unrelated_cast
            || self.cfi_mfcall
    }

    /// CFI 间接调用检查 (cfi-icall / cfi-mfcall)。
    pub fn needs_cfi_icall(&self) -> bool {
        self.cfi_icall || self.cfi_mfcall
    }
}

/// 单个 TU 内的全局插桩上下文 (guard 计数器命名、TU init 状态)。
struct InstrumentCtx {
    /// TU init 是否还有效 (每个 TU 仅插入一次)。
    tu_init_pending: bool,
    /// 下一个 guard 计数器名序号。
    guard_counter: usize,
    /// TU 全局的 guard 计数,用于每函数后置基础值。
    next_guard_id: u32,
    /// 目标架构 (影响 KASAN shadow 偏移)。
    arch: Arch,
    /// KCOV 合并: always_inline 函数名集合。
    inlined_funcs: HashSet<String>,
    /// KCOV 合并: 函数名 -> 调用者函数名。
    inline_callers: HashMap<String, String>,
    /// MSAN: 已插入 `__msan_poison` 的局部变量名。读取这些名字时补 load 检查
    /// （dcc 原生的 load 检查只覆盖 `*p` / `a[i]` / `p->m` 三种形状）。
    msan_poisoned: HashSet<String>,
    /// KCOV 合并: 已分配 guard 的函数 -> (数组名, base_id)。
    func_guard_map: HashMap<String, (String, u32)>,
    /// 当前是否身处 `&lvalue` 的**地址语境**（嵌套深度）。
    ///
    /// `&p->m` / `&a[i]` / `&*p` 里没有内存访问，所以 KASAN/MSAN/DFSAN 的
    /// load 检查一条都不该发。以前`Deref`/`Index`/`ArrowMember` 不看语境，
    /// `&静态对象.成员` 也会被包成 `(__asan_loadN(addr, sz), addr)` —— 那个逗号
    /// 表达式不再是编译期常量，`asm goto` 的 `"i"` 约束当场折不出来（实测
    /// `init/main.c` 的 `pr_debug()`：`&descriptor.key.dd_key_false` 被 KASAN 包了一层，
    /// 内联后报 `jump_label.h:37` E0311）。
    ///
    /// 用**深度**而不是 bool：`&*&x` 这种嵌套要能回到上一层语境，bool 一旦置位
    /// 就没法区分“外层已经离开了地址语境”。
    addr_of_depth: u32,
    /// 追加到 TU 末尾的 UBSan 元数据全局对象（真实存在的静态对象）。
    ///
    /// 放在 AST 里而不是 codegen 里：元数据对象就是普通的只读/可写静态初始化，
    /// 交给既有的全局初始化器路径（字符串池、符号重定位、`.data` 布局）即可，
    /// 不需要在每个后端各写一套 `lea` + 手工补丁。
    ubsan_meta_decls: Vec<Decl>,
    /// 类型描述符去重表：`(type_kind, type_info, type_name)` → 全局符号名。
    ubsan_type_descs: HashMap<(u16, u16, String), String>,
    /// 诊断数据对象去重表：内容键 → 全局符号名。
    ubsan_data_objs: HashMap<String, String>,
    /// 元数据/临时量名字序号。
    ubsan_seq: usize,
    /// KCOV trace-cmp 临时量名字序号。
    ///
    /// 名字必须**逐包装器唯一**：`__dcc_cmp_a` 这种固定名在嵌套比较里会被
    /// 多层 StmtExpr 同名遮蔽，而后端的家分配以名字为键，内层临时量会拿到
    /// 外层同名量的同一个栈槽（内核 `d_is_dir(a) != d_is_dir(b)` 的右操作数
    /// 把左值槽覆盖，graft_tree 误判 -ENOTDIR）。
    cmp_seq: usize,
    /// 预处理输出行号 → 源文件行号的映射。
    ///
    /// UBSan 的 `source_location` 是**写进目标文件的数据**，不能在诊断打印时才
    /// 回映射；`span.line` 此刻是预处理流的行号（内核 cgroup.c 的 6319 会变成
    /// 130146），必须先经这张表换算，否则运行期报告指向不存在的源码行。
    line_map: Vec<crate::preproc::LineSpan>,
}

impl InstrumentCtx {
    fn new(arch: Arch) -> Self {
        Self {
            tu_init_pending: false,
            guard_counter: 0,
            next_guard_id: 0,
            arch,
            inlined_funcs: HashSet::new(),
            inline_callers: HashMap::new(),
            msan_poisoned: HashSet::new(),
            func_guard_map: HashMap::new(),
            addr_of_depth: 0,
            ubsan_meta_decls: Vec::new(),
            ubsan_type_descs: HashMap::new(),
            ubsan_data_objs: HashMap::new(),
            ubsan_seq: 0,
            cmp_seq: 0,
            line_map: Vec::new(),
        }
    }

    /// 分配每函数 guard 计数器 (uint32[N] 全局数组名)。
    fn alloc_guard_var(&mut self) -> String {
        let name = format!("__dcc_cov_guards_{}", self.guard_counter);
        self.guard_counter += 1;
        name
    }

    /// 起始 guard id (每函数递增,留 0 给"全函数 entry")。
    fn next_guard(&mut self) -> u32 {
        let g = self.next_guard_id;
        self.next_guard_id += 1;
        g
    }
}

/// 顶层入口:在 driver parse 之后、IR lower 之前调用。
/// `arch` 用于 KASAN-kernel shadow 偏移选择与 HWASAN 内联 tag 检查。
pub fn instrument_program(
    prog: &mut Program,
    flags: SanitizerFlags,
    arch: Arch,
    line_map: &[crate::preproc::LineSpan],
) {
    if !flags.any() {
        return;
    }
    let mut ctx = InstrumentCtx {
        tu_init_pending: flags.needs_tu_init(),
        line_map: line_map.to_vec(),
        ..InstrumentCtx::new(arch)
    };
    // KCOV 跨函数 inline 合并: 预扫描识别 always_inline 函数
    // 及其调用者, 以便在插桩时为内联函数复用调用者的 guard 数组。
    if flags.needs_edge_coverage() {
        build_inline_map(prog, &mut ctx);
    }
    // 两遍处理: 第一遍处理非内联函数, 第二遍处理内联函数。
    // 这样内联函数可以找到调用者已分配的 guard 数组。
    for decl in prog.decls.iter_mut() {
        if let Decl::Func(f) = decl {
            if !ctx.inlined_funcs.contains(f.name.name.as_str()) {
                instrument_func(f, flags, &mut ctx);
            }
        }
    }
    for decl in prog.decls.iter_mut() {
        if let Decl::Func(f) = decl {
            if ctx.inlined_funcs.contains(f.name.name.as_str()) {
                instrument_func(f, flags, &mut ctx);
            }
        }
    }
    // UBSan 元数据对象：插桩期间按需累积，统一追加到 TU 末尾。
    // 它们只被刚插入的 handler 调用引用，本身绝不能再走插桩。
    if !ctx.ubsan_meta_decls.is_empty() {
        let decls = std::mem::take(&mut ctx.ubsan_meta_decls);
        prog.decls.extend(decls);
    }
}

/// 预扫描: 收集 always_inline / flatten 函数名及其调用者映射。
/// 当函数 B 标记为 always_inline 且仅被 A 调用时,
/// B 的 guard 数组可合并到 A 的数组中 (KCOV 跨函数 inline 合并)。
fn build_inline_map(prog: &Program, ctx: &mut InstrumentCtx) {
    let mut inline_set: HashSet<String> = HashSet::new();
    for decl in &prog.decls {
        if let Decl::Func(f) = decl {
            if (f.is_always_inline || f.is_flatten) && f.body.is_some() {
                inline_set.insert(f.name.name.to_string());
            }
        }
    }
    if inline_set.is_empty() {
        return;
    }
    let mut caller_count: HashMap<String, Vec<String>> = HashMap::new();
    for decl in &prog.decls {
        if let Decl::Func(f) = decl {
            if f.body.is_none() {
                continue;
            }
            let mut callees: HashSet<String> = HashSet::new();
            collect_func_calls(f, &mut callees);
            for callee in &callees {
                if inline_set.contains(callee) {
                    caller_count
                        .entry(callee.clone())
                        .or_default()
                        .push(f.name.name.to_string());
                }
            }
        }
    }
    // 仅当 inline 函数只有一个调用者时才合并
    for (func, callers) in &caller_count {
        if callers.len() == 1 {
            ctx.inlined_funcs.insert(func.clone());
            ctx.inline_callers.insert(func.clone(), callers[0].clone());
        }
    }
}

/// 收集函数体中的所有直接调用目标名。
fn collect_func_calls(func: &FuncDecl, callees: &mut HashSet<String>) {
    if let Some(body) = &func.body {
        collect_calls_in_block(body, callees);
    }
}

fn collect_calls_in_block(block: &Block, callees: &mut HashSet<String>) {
    for item in &block.items {
        collect_calls_in_item(item, callees);
    }
}

/// 单个 `BlockItem` 的调用收集。存在的理由与 `ssa::structure::item_has_unstructured_flow`
/// 同一条：`Stmt::Switch.prelude` 是 `Vec<BlockItem>` 而不是 `Block`，没有这个入口就得为
/// prelude 造一个临时 `Block`，而那样一来「prelude 与普通块同进同退」这条判据没有着力点。
fn collect_calls_in_item(item: &BlockItem, callees: &mut HashSet<String>) {
    match item {
        BlockItem::Stmt(s) => collect_calls_in_stmt(s, callees),
        BlockItem::Decl(Decl::Func(f)) => {
            if let Some(body) = &f.body {
                collect_calls_in_block(body, callees);
            }
        },
        _ => {},
    }
}

fn collect_calls_in_stmt(stmt: &Stmt, callees: &mut HashSet<String>) {
    match stmt {
        Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. } => {
            collect_calls_in_expr(e, callees);
        },
        Stmt::If {
            cond, then_, else_, ..
        } => {
            collect_calls_in_expr(cond, callees);
            collect_calls_in_stmt(then_, callees);
            if let Some(e) = else_ {
                collect_calls_in_stmt(e, callees);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { body, cond, .. } => {
            collect_calls_in_expr(cond, callees);
            collect_calls_in_stmt(body, callees);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                collect_calls_in_stmt(i, callees);
            }
            if let Some(c) = cond {
                collect_calls_in_expr(c, callees);
            }
            if let Some(s) = step {
                collect_calls_in_expr(s, callees);
            }
            collect_calls_in_stmt(body, callees);
        },
        Stmt::Block { b, .. } => collect_calls_in_block(b, callees),
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            collect_calls_in_expr(expr, callees);
            // prelude（第一个 `case` 之前的语句与声明）里同样可能有调用：只看 cases 会
            // 把「只在 prelude 里出现的被调函数」漏出调用图。
            for it in prelude {
                collect_calls_in_item(it, callees);
            }
            for c in cases {
                collect_calls_in_block(&c.body, callees);
            }
        },
        Stmt::Label { stmt, .. } => collect_calls_in_stmt(stmt, callees),
        _ => {},
    }
}

fn collect_calls_in_expr(expr: &Expr, callees: &mut HashSet<String>) {
    match expr {
        Expr::Call { callee, args, .. } => {
            if let Expr::Ident { name, .. } = callee.as_ref() {
                callees.insert(name.name.to_string());
            }
            for a in args {
                collect_calls_in_expr(a, callees);
            }
        },
        Expr::Binop { l, r, .. } => {
            collect_calls_in_expr(l, callees);
            collect_calls_in_expr(r, callees);
        },
        Expr::Unary { e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::Deref { e, .. }
        | Expr::Cast { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. } => {
            collect_calls_in_expr(e, callees);
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            collect_calls_in_expr(cond, callees);
            collect_calls_in_expr(then_, callees);
            collect_calls_in_expr(else_, callees);
        },
        Expr::Comma { l, r, .. } => {
            collect_calls_in_expr(l, callees);
            collect_calls_in_expr(r, callees);
        },
        Expr::Index { arr, idx, .. } => {
            collect_calls_in_expr(arr, callees);
            collect_calls_in_expr(idx, callees);
        },
        Expr::Member { expr, .. } => collect_calls_in_expr(expr, callees),
        Expr::Assign { l, r, .. } => {
            collect_calls_in_expr(l, callees);
            collect_calls_in_expr(r, callees);
        },
        Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. } => {
            collect_calls_in_expr(e, callees);
        },
        Expr::StmtExpr { block, .. } => collect_calls_in_block(block, callees),
        Expr::InitList { inits, .. } | Expr::CompoundLit { inits, .. } => {
            for init in inits {
                match init {
                    InitItem::Expr(e) => collect_calls_in_expr(e, callees),
                    InitItem::Designated { value, .. } => collect_calls_in_expr(value, callees),
                }
            }
        },
        _ => {},
    }
}

fn instrument_func(func: &mut FuncDecl, flags: SanitizerFlags, ctx: &mut InstrumentCtx) {
    if func.body.is_none() {
        return;
    }
    // 计算本函数实际启用的 sanitizer 通道
    let func_flags = effective_flags(&func.no_sanitize, flags);
    if !func_flags.any() {
        return;
    }
    let span = func.span.clone();
    let mut prologue: Vec<BlockItem> = Vec::new();

    // TU init (每个通道在第一个 active 函数前各插入一次):
    // 重新计算"待 init 但函数级有效"位:通道 (kasan/hwasan/ubsan/kcsan)
    // 在 func_flags 中已 enabled 且 ctx.tu_init_pending 仍置位时插入。
    if ctx.tu_init_pending {
        // 仅对函数实际启用的通道插 TU init
        let pending_func_init = SanitizerFlags {
            kasan: func_flags.kasan,
            kernel_mode: func_flags.kernel_mode,
            hwasan: func_flags.hwasan,
            ubsan: func_flags.ubsan,
            ubsan_checks: func_flags.ubsan_checks,
            kcsan: func_flags.kcsan,
            kcov: false,
            cov_trace_pc_guard: false,
            ubsan_accepted_only: 0,
            kernel_abi: func_flags.kernel_abi,
            cov_trace_cmp: false,
            cov_trace_switch: false,
            cov_8bit_counters: func_flags.cov_8bit_counters,
            cov_pc_table: func_flags.cov_pc_table,
            cov_stack_depth: false,
            cov_stack_depth_min: 0,
            fuzzer: false,
            msan: func_flags.msan,
            dfsan: false,
            cfi_icall: false,
            cfi_vcall: false,
            cfi_nvcall: false,
            cfi_derived_cast: false,
            cfi_unrelated_cast: false,
            cfi_mfcall: false,
        };
        prologue.extend(tu_init_calls(pending_func_init, &span));
        // 一旦任何函数接受了 TU init,就清除 pending。
        // 简化:对每个通道,pending 由本函数判断是否还能由更靠前的函数消化;
        // 当前实现:第一次有体函数消化所有 pending (够用 - 真实场景下
        // 入口函数一般不会 excluded)。
        ctx.tu_init_pending = false;
    }

    // KCOV/Fuzzer 边覆盖:声明每函数 guard 计数器 + TU 全局索引数组
    // KCOV 合并: 内联函数复用调用者的 guard 数组, 不单独分配。
    let func_name = func.name.name.to_string();
    let is_inlined = ctx.inlined_funcs.contains(func_name.as_str());
    let (guard_var, func_guard_base) = if func_flags.needs_edge_coverage() {
        if is_inlined {
            // 内联函数: 复用调用者的 guard 数组
            if let Some(caller) = ctx.inline_callers.get(func_name.as_str()).cloned() {
                if let Some((arr, _base)) = ctx.func_guard_map.get(&caller).cloned() {
                    let inline_base = ctx.next_guard();
                    ctx.func_guard_map
                        .insert(func_name.to_string(), (arr.clone(), inline_base));
                    (Some(arr), inline_base)
                } else {
                    // 调用者未找到 guard, 降级为独立分配
                    let name = ctx.alloc_guard_var();
                    prologue.push(guard_array_decl(&name, &span));
                    let g = ctx.next_guard();
                    prologue.push(guard_init(&g, &span));
                    ctx.func_guard_map
                        .insert(func_name.to_string(), (name.clone(), g));
                    (Some(name), g)
                }
            } else {
                let name = ctx.alloc_guard_var();
                prologue.push(guard_array_decl(&name, &span));
                let g = ctx.next_guard();
                prologue.push(guard_init(&g, &span));
                ctx.func_guard_map
                    .insert(func_name.to_string(), (name.clone(), g));
                (Some(name), g)
            }
        } else {
            let name = ctx.alloc_guard_var();
            prologue.push(guard_array_decl(&name, &span));
            let g = ctx.next_guard();
            prologue.push(guard_init(&g, &span));
            ctx.func_guard_map
                .insert(func_name.to_string(), (name.clone(), g));
            (Some(name), g)
        }
    } else {
        (None, 0)
    };

    // 函数入口回调 (KCOV trace_pc + KCSAN func_entry)
    prologue.extend(func_entry_calls(func_flags, &span));

    if let Some(body) = &mut func.body {
        // 插桩函数体
        instrument_block(&mut body.items, func_flags, ctx, guard_var.as_deref(), func_guard_base);
        // 拼接 prologue
        if !prologue.is_empty() {
            let mut combined = prologue;
            combined.append(&mut body.items);
            body.items = combined;
        }
    }
}

fn instrument_block(
    items: &mut [BlockItem],
    flags: SanitizerFlags,
    ctx: &mut InstrumentCtx,
    guard_var: Option<&str>,
    guard_base: u32,
) {
    for item in items.iter_mut() {
        match item {
            BlockItem::Decl(Decl::Func(f)) => {
                // 嵌套函数:每个嵌套函数拿到自己的 ctx 状态,但共享 TU init 标志
                if f.body.is_some() {
                    let func_flags = effective_flags(&f.no_sanitize, flags);
                    let span = f.span.clone();
                    let mut prologue: Vec<BlockItem> = Vec::new();
                    let nested_guard_var = if func_flags.needs_edge_coverage() {
                        let name = ctx.alloc_guard_var();
                        prologue.push(guard_array_decl(&name, &span));
                        Some(name)
                    } else {
                        None
                    };
                    let nested_guard_base = if func_flags.needs_edge_coverage() {
                        let g = ctx.next_guard();
                        prologue.push(guard_init(&g, &span));
                        g
                    } else {
                        0
                    };
                    prologue.extend(func_entry_calls(func_flags, &span));
                    if let Some(body) = &mut f.body {
                        instrument_block(
                            &mut body.items,
                            func_flags,
                            ctx,
                            nested_guard_var.as_deref(),
                            nested_guard_base,
                        );
                        if !prologue.is_empty() {
                            let mut combined = prologue;
                            combined.append(&mut body.items);
                            body.items = combined;
                        }
                    }
                }
            },
            BlockItem::Decl(Decl::Var(v)) => {
                let item_span = v.span.clone();
                // 声明**前**要插的语句（VLA 边界检查）。
                //
                // 内核 `lib/ubsan.h` 没有 vla-bound 入口（只有枚举值），发出来就是
                // undefined reference；在 `-D__KERNEL__` 下直接不发射。
                let mut before: Vec<BlockItem> = Vec::new();
                if flags.needs_ubsan_vla_bound() && !flags.kernel_abi {
                    if let Some(bound) = vla_bound_expr(v) {
                        before.push(BlockItem::Stmt(Stmt::Expr {
                            e: vla_bound_check(bound, &item_span, ctx),
                            span: item_span.clone(),
                        }));
                    }
                }
                // 声明**后**要插的语句（MSAN poison）。
                //
                // 没有这一步，`__msan_check_load_N` 永远看不到 poison 位
                // （shadow 默认全 0），`-fsanitize=memory` 就只是空转调用。
                // 有初始化器的变量不打：随后的 store 会把它解开；
                // static/TLS 的初值由 .data/.bss 保证；VLA 的大小是运行期
                // 表达式，且已由上面的 vla-bound 通道处理。
                let mut after: Vec<BlockItem> = Vec::new();
                if flags.msan
                    && !v.is_static
                    && !v.is_extern
                    && !v.is_thread_local
                    && v.init.is_none()
                    && !matches!(v.ty, Type::Array(_, ArraySize::Var(_)))
                    && v.ty.size() > 0
                {
                    ctx.msan_poisoned.insert(v.name.name.to_string());
                    after.push(BlockItem::Stmt(Stmt::Expr {
                        e: msan_poison_call(&v.name, &v.ty, &item_span),
                        span: item_span.clone(),
                    }));
                }
                // 注意这里**不能**用 `return` 提前跳过：那会结束整个
                // `instrument_block`，把同一个块里声明之后的语句全部漏掉
                // （实测：`int *p = …; return *p;` 的对齐/越界检查全没了）。
                if !before.is_empty() || !after.is_empty() {
                    // 到此不再借用 v，item 可整体替换成 `{ before…, 原声明, after… }`。
                    let original = std::mem::replace(
                        item,
                        BlockItem::Stmt(Stmt::Expr {
                            e: Expr::Int {
                                v: 0,
                                span: item_span.clone(),
                                ty: Type::Int,
                            },
                            span: item_span.clone(),
                        }),
                    );
                    let mut items = before;
                    items.push(original);
                    items.extend(after);
                    *item = BlockItem::Stmt(Stmt::Block {
                        b: Block {
                            items,
                            span: item_span.clone(),
                        },
                        span: item_span,
                    });
                }
            },
            BlockItem::Decl(_) => {},
            BlockItem::Stmt(stmt) => {
                instrument_stmt(stmt, flags, ctx, guard_var, guard_base);
            },
        }
    }
}
