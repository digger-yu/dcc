// RISC-V 64 backend - 状态结构体定义.
//
// 与 aarch64 / arm 后端的 struct_def.rs 保持同构: 本文件只承载 codegen 状态
// (结构体字段 + RVV 配置), 构造与 compile/finalize 主干在 pipeline.rs。
// 纯搬迁: 字段顺序、可见性、注释均与原实现一致。
use super::BranchKind;
use crate::ast::Field;
use crate::codegen::shared::elf::{ComdatGroup, ElfRela, ElfSection, ElfSym};
use crate::ir::ValueType;
use crate::target::Target;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// RVV 向量配置参数
#[derive(Clone, Copy, Debug)]
pub(crate) struct RvvConfig {
    vlen: u16,      // 向量寄存器位宽 (128/256/512/1024)
    elen: u16,      // 最大元素位宽
    vtype_val: u32, // vtype 编码值
}

impl Default for RvvConfig {
    fn default() -> Self {
        Self {
            vlen: 128,
            elen: 64,
            vtype_val: 0,
        } // vtype=0: SEW=64, LMUL=1, TA, MA
    }
}

pub struct Riscv64Codegen {
    pub(crate) code: Vec<u8>,
    pub(crate) rodata: Vec<u8>,
    pub(crate) entry: u64,
    pub(crate) relocatable: bool,
    pub(crate) symbols: Vec<ElfSym>,
    pub(crate) relocations: Vec<ElfRela>,
    pub(crate) rodata_relocations: Vec<ElfRela>,
    pub(crate) func_sizes: HashMap<String, u64>,
    /// 迁移期: 写入侧继续用此 HashMap; 读取侧请走 `Self::snapshot_layout()`。
    pub(crate) labels: HashMap<String, u64>,
    pub(crate) locals: HashMap<String, i32>,
    /// 本 TU 里"是函数"的名字集合。
    ///
    /// `Local(name)` 在值位置既可能是函数指示符（要取址），也可能是别的 TU
    /// 定义的**外部全局对象**（要读出内容）。既然符号表分不出函数与对象，
    /// 就靠这份集合判定，别再靠"名字不认识就当函数"。
    pub(crate) func_names: HashSet<String>,
    /// 全局对象在其**所属节**内的偏移（节见 `global_sec`）。
    ///
    /// 名字沿用 `global_rodata` 是因为它是所有"这是什么全局"判定和取址路径的
    /// 唯一入口；`.data`/`.bss` 落地后它不再等于".rodata 偏移"。
    pub(crate) global_rodata: HashMap<String, u64>,
    /// 全局对象所在节: 2=`.rodata` 3=`.data` 4=`.bss`（与 ELF 节号一致）
    pub(crate) global_sec: HashMap<String, u16>,
    /// `.data` 内容（可写、有非零初值）
    pub(crate) data: Vec<u8>,
    /// `.bss` 字节数（SHT_NOBITS，零初值/无初值）
    pub(crate) bss_size: u64,
    /// `.rela.data`：`.data` 里那些"存的是符号地址"的槽位
    pub(crate) data_relocations: Vec<ElfRela>,
    pub(crate) float_refs: Vec<(u64, u64, bool)>, // (code_pos, rodata_off, is_double)
    pub(crate) const64_refs: Vec<(u64, u64)>, // (code_pos, rodata_offset) for 64-bit const loads
    pub(crate) sym_index: HashMap<String, u32>,
    pub(crate) stack_bytes: i32,
    pub(crate) frame_bytes: i32,
    /// 帧内保存 ra(x1)/fp(s0) 的偏移; -1 = 本函数为叶子，不保存 (不扰动帧)。
    pub(crate) ret_addr_off: i32,
    /// 聚合返回 (sret) 时, caller 传入的隐藏返回缓冲区指针 (入口 a0) 在帧内的
    /// 保存槽; -1 = 本函数非 sret 返回。函数体会算坏 a0, 返回 memcpy 前需恢复。
    pub(crate) sret_save_off: i32,
    pub(crate) emitted_return: bool,
    pub(crate) source_name: String,
    pub(crate) label_serial: u32,
    pub(crate) pending_branches: Vec<(u64, String, BranchKind)>,
    pub(crate) extra_sections: Vec<ElfSection>,
    /// COMDAT group definitions
    pub(crate) comdat_groups: Vec<ComdatGroup>,
    pub(crate) current_return_ty: Option<ValueType>,
    pub(crate) aggregate_fields: HashMap<String, (Arc<Vec<Field>>, bool)>,
    /// 声明为变参的函数: 名字 → 命名(固定)参数个数。
    /// psABI: 变参调用时**匿名**浮点实参走整数寄存器，命名参数仍按普通
    /// 约定（`g(int, double, ...)` 的 double 在 fa0，之后的 1.5 在 a1）。
    pub(crate) variadic_fns: HashMap<String, usize>,
    /// 出参溢出区在帧内的基址（psABI 要求栈上实参位于调用时 sp 的 [0, n*8)，
    /// 因此预留区必须坐在帧底；-1 表示本函数没有溢出实参）
    pub(crate) out_args_base: i32,
    /// 生成前扫描出的"单次调用最大实参个数"
    pub(crate) pending_out_args: usize,
    pub(crate) rvv: RvvConfig,
    /// 当前函数是否为 variadic
    pub(crate) is_current_func_variadic: bool,
    /// 寄存器保存区在 frame 内的起始偏移 (a0..a7 + fa0..fa7 顺序存 16 槽)
    pub(crate) va_save_base_off: i32,
    /// 变参函数命名参数消耗的 GP 槽数 (a0..a7): __builtin_va_start 据此初始化
    /// gp_offset = va_named_gp * 8 (命名参数已占用这些寄存器, 首个 va_arg 跳过它们)。
    pub(crate) va_named_gp: i32,
    /// 变参函数命名参数消耗的 FP 槽数 (fa0..fa7): va_start 据此初始化 fp_offset。
    pub(crate) va_named_flt: i32,
    /// 下一个 GP va_arg 槽位索引 (0..7, 对应 a0..a7)
    pub(crate) va_gp_offs: i32,
    /// 下一个 float va_arg 槽位索引 (0..7, 对应 fa0..fa7)
    pub(crate) va_flt_offs: i32,
    /// 文件级 asm 原始文本行 (GlobalAsm)
    pub(crate) raw_global_asm_lines: Vec<String>,
    /// 函数级内联 asm 原始文本行: (函数名, 行列表)
    pub(crate) raw_func_asm_lines: Vec<(String, Vec<String>)>,
    /// dcc 编不出、必须透传给 GAS 的行记录 (TU 级降级判据, 由 asm_source 产出)。
    /// 注意: 这里只记事实, 不在本后端报错也不降级。
    pub(crate) asm_passthrough: Vec<crate::codegen::shared::asm_source::AsmPassthroughRecord>,
    /// 透传语句在 .text 内的起点与其 GAS 行 (降级时按位插入文本)。
    pub(crate) asm_passthrough_regions: Vec<(u64, Vec<String>)>,
    /// 编译诊断
    pub(crate) diagnostics: Vec<crate::diagnostics::Diagnostic>,
    /// 本 TU 是否已报过"riscv64 不支持 __int128"（避免逐表达式重复报）。
    pub(crate) reported_i128_unsupported: bool,
    /// `#pragma STDC FENV_ACCESS ON`：浮点运算改用 `rm=DYN`（由 frm CSR /
    /// `fesetround()` 决定舍入），否则用静态 RNE（gcc 默认，性能更好）。
    pub(crate) fenv_access: bool,
    /// 扩展门控（P0-7）：在唯一发射出口记账，收尾时与 `-march` 比对。
    pub(crate) ext_gate: crate::codegen::riscv64::ext_gate::ExtGate,
    /// Stack protector: 当前函数 canary 槽位偏移, 0 表示未启用
    pub(crate) canary_slot_off: i32,
    /// -mrecord-mcount: ftrace call site positions for __mcount_loc section
    pub(crate) mcount_loc_entries: Vec<(u64, String)>,
    /// TLS 全局变量集合 (名称 -> 偏移), 用于 load_global_addr_a0 分发 TLS 访问序列
    pub(crate) tls_globals: HashMap<String, u64>,
    pub(crate) _target: Target,
    /// break/continue 标签栈: (break_label, continue_label)
    pub(crate) break_continue_stack: Vec<(String, String)>,
    /// GNU asm label 映射: C 名 → asm("label") 覆盖名
    pub(crate) asm_label_map: HashMap<String, String>,
    /// DWARF 行号表条目: (pc, source_line)
    pub(crate) line_entries: Vec<(u64, u32)>,
}
