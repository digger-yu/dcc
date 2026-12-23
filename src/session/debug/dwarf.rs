// src/debug.rs - 完整调试信息生成
//   DWARF v4/v5 + .BTF + .eh_frame + .orc_unwind_ip + .debug_frame +
//   .debug_aranges + .debug_ranges + .debug_pubnames + .debug_names +
//   .debug_macro + .gdb_index + split-dwarf + AArch64/RISC-V
//
//   * pahole / objtool 解析 BTF + DWARF 结构体 + FDE 帧表
//   * addr2line / GDB 需要 DWARF 行号表 + DIEs + 字符串表
//   * split-dwarf 把 .debug_* 大节拆到 .dwo，骨架只留地址 + 索引
//   * 跨架构: x86_64 / aarch64 / riscv64 在 CIE augmentation / RA 寄存器号
//     上有所区别；EH 帧 CIE 必须分别编码，DWARF v4 字节序按目标 ABI 决定
//
// 公共 API:
//   * `build_dwarf(source, funcs)` 兼容旧签名 → 自动派发到 `build_dwarf_full`
//   * `build_btf_probe()` 兼容旧签名 → 完整 BTF
//   * `build_eh_frame(funcs)` 兼容旧签名 → x86_64 默认
//   * `build_orc_unwind_ip(funcs)` 兼容旧签名
//   * `dwarf_elf_sections(sec)` 转 ELF 节列表
//   * `build_dwarf_full(cu, opts)` 完整入口
//   * `build_eh_frame_with_arch(funcs, arch)` 跨架构
//   * `build_gdb_index(funcs)` 链接器 -Wl,--gdb-index 数据
//
// 模块级 `non_upper_case_globals` allow: DWARF v4 规范常量 (DW_TAG_* /
// DW_AT_* / DW_FORM_* / DW_CFA_* / DW_LNS_* / DW_LNE_* / DW_LNCT_* /
// DW_INL_*) 严格沿用规范原名, 改写为 ALL_CAPS 会丢失与规范章节对应.

use crate::codegen::shared::elf::{ElfSection, SHF_ALLOC, SHT_PROGBITS};

// 公共类型

/// 目标架构（用于 EH 帧 CIE 编码 + 寄存器编号）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchKind {
    X86_64,
    AArch64,
    RiscV64,
    RiscV32,
    Mips,
    Mips64,
    Arm,
}

impl ArchKind {
    /// DWARF v4 寄存器编号约定：返回地址寄存器
    pub fn dwarf_reg_ra(self) -> u8 {
        match self {
            ArchKind::X86_64 => 16,                  // %rip
            ArchKind::AArch64 => 30,                 // PC (R30)
            ArchKind::RiscV64 => 1,                  // ra (x1)
            ArchKind::RiscV32 => 1,                  // ra (x1)
            ArchKind::Mips | ArchKind::Mips64 => 31, // $ra
            ArchKind::Arm => 14,                     // R14 (lr)
        }
    }
    /// 帧基址寄存器
    pub fn dwarf_reg_fp(self) -> u8 {
        match self {
            ArchKind::X86_64 => 6,                   // x86_64 CIE 用 rsp-relative CFA
            ArchKind::AArch64 => 29,                 // FP (X29)
            ArchKind::RiscV64 => 8,                  // s0/fp (x8)
            ArchKind::RiscV32 => 8,                  // s0/fp (x8)
            ArchKind::Mips | ArchKind::Mips64 => 30, // $fp
            ArchKind::Arm => 11,                     // R11 (fp)
        }
    }
    /// 把本后端 GP 的**硬件编号**（x86_64：REX 三字段编出来的那个 0..31）翻成
    /// DWARF 寄存器号。返回 None = 本 target 今天拿不出这个对应关系。
    ///
    /// 为什么需要一个专门的表而不是直接拿硬件号用：SysV/x86-64 psABI 的 DWARF 编号顺序与
    /// 机器码编码**不一样**（rdx=1、rcx=2、rsi=4、rdi=5、rbp=6、rsp=7）。拿硬件号发
    /// `DW_OP_reg` 就是让调试器去读另一个寄存器 —— 一个看不见的错（比不报位置更坏）。
    ///
    /// 只定义 x86_64：其他 target 的后端今天不消费 `Location::Reg`（见
    /// `codegen::shared::homes::home_support` 只有 x86_64 是 StackAndRegister），所以下面
    /// 一律 None而不是猜一张没对拍过的表。
    pub fn dwarf_reg_of_gp_hw(self, hw: u8) -> Option<u8> {
        match self {
            ArchKind::X86_64 => match hw {
                0 => Some(0), // rax
                1 => Some(2), // rcx
                2 => Some(1), // rdx
                3 => Some(3), // rbx
                4 => Some(7), // rsp
                5 => Some(6), // rbp
                6 => Some(4), // rsi
                7 => Some(5), // rdi
                // r8..r15 两侧同序；APX 的 r16..r31 也在 DWARF 的 reg16..reg31 上
                n @ 8..=31 => Some(n),
                _ => None,
            },
            _ => None,
        }
    }

    /// 字宽（字节）
    pub fn address_size(self) -> u8 {
        match self {
            ArchKind::X86_64 | ArchKind::AArch64 | ArchKind::RiscV64 | ArchKind::Mips64 => 8,
            ArchKind::Mips | ArchKind::Arm | ArchKind::RiscV32 => 4,
        }
    }
    /// EH 帧 CIE augmentation 字符串
    pub fn cie_augmentation(self) -> &'static str {
        // 所有架构都输出 "zR" (带 FDE encoding 0x1b), 这样 ld 可以生成
        // .eh_frame_hdr (binary search 表, CET / glibc unwinder 依赖).
        // 之前 x86_64 走 “” augmentation 路径, ld 报
        // "no .eh_frame_hdr table will be created" + "PHDR segment not
        // covered by LOAD segment".
        match self {
            ArchKind::X86_64
            | ArchKind::AArch64
            | ArchKind::RiscV64
            | ArchKind::RiscV32
            | ArchKind::Mips
            | ArchKind::Mips64
            | ArchKind::Arm => "zR",
        }
    }
    /// DW_CFA_def_cfa 默认寄存器编号
    pub fn cfa_register(self) -> u8 {
        match self {
            ArchKind::X86_64 => 7,                   // rsp
            ArchKind::AArch64 => 31,                 // sp
            ArchKind::RiscV64 => 2,                  // sp
            ArchKind::RiscV32 => 2,                  // sp
            ArchKind::Mips | ArchKind::Mips64 => 29, // $sp
            ArchKind::Arm => 13,                     // sp (R13)
        }
    }
}

/// 调试生成选项
#[derive(Debug, Clone)]
pub struct DebugOptions {
    /// -g 等级：0=off, 1=g1, 2=g2 (DWARF), 3=g3 (含宏)
    pub level: u8,
    /// `-gmlt` / `-gline-tables-only`：只发 `.debug_line` 与子程序骨架，
    /// 不发类型/变量 DIE（也不为其按需发 DIE）。与 `level` 正交：
    /// 等级决定行表密度，本位决定要不要展开类型图。
    pub line_tables_only: bool,
    /// DWARF 版本：4 或 5（默认 4）
    pub dwarf_version: u8,
    /// -gsplit-dwarf: 拆出 .debug_*.dwo
    pub split_dwarf: bool,
    /// -gpubnames: 写 .debug_pubnames + .debug_pubtypes
    pub pubnames: bool,
    /// --gdb-index: 链接阶段写 .gdb_index
    pub gdb_index: bool,
    /// 目标架构
    pub arch: ArchKind,
    /// 是否小端
    pub little_endian: bool,
    /// 是否 64 位
    pub is_64bit: bool,
    /// 源文件（CU 顶层 .debug_info 写 DW_AT_name）
    pub source_name: String,
    /// 编译目录（DW_AT_comp_dir）
    pub comp_dir: Option<String>,
    /// 厂商（如 "GNU" / "dcc"）
    pub producer: String,
    /// minimal_instruction_length
    pub min_insn_len: u8,
    /// 行号程序: max_ops_per_insn (DWARF 4 必须为 1)
    pub max_ops_per_insn: u8,
    /// 行号程序: default_is_stmt
    pub default_is_stmt: u8,
    /// 行号程序: line_base
    pub line_base: i8,
    /// 行号程序: line_range
    pub line_range: u8,
    /// 行号程序: opcode_base
    pub opcode_base: u8,
}

impl Default for DebugOptions {
    fn default() -> Self {
        Self {
            level: 0,
            line_tables_only: false,
            dwarf_version: 4,
            split_dwarf: false,
            pubnames: false,
            gdb_index: false,
            arch: ArchKind::X86_64,
            little_endian: true,
            is_64bit: true,
            source_name: "<unknown>".to_string(),
            comp_dir: None,
            producer: format!("dcc {}", env!("CARGO_PKG_VERSION")),
            min_insn_len: 1,
            max_ops_per_insn: 1,
            default_is_stmt: 1,
            line_base: -5,
            line_range: 14,
            opcode_base: 13,
        }
    }
}

/// 单个源文件位置记录（PC → 行/列/文件）
#[derive(Debug, Clone, Copy)]
pub struct LineEntry {
    pub pc: u64,
    pub line: u32,
    pub column: u32,
    pub file_idx: u16,      // 0-based into debug_str source list
    pub discriminator: u16, // DWARF 4 inlined function discriminator
    pub is_stmt: bool,
    pub basic_block: bool,
}

/// 函数 PC 与大小（供 eh_frame FDE / DWARF DW_AT_low_pc 生成）
#[derive(Debug, Clone, Default)]
pub struct FuncFrame {
    pub pc: u64,
    pub size: u32,
    /// FDE 内 CFI 指令字节流 (从 CFA 初始指令之后开始; 不含末尾 advance_loc).
    /// 为空表示该函数无 CFI 信息 (沿用 CIE 默认 CFA = rsp + 8).
    /// 字节流内: DW_CFA_def_cfa / DW_CFA_def_cfa_offset /
    /// DW_CFA_offset / DW_CFA_restore 等 uleb128 编码指令按顺序串接.
    pub cfi_ops: Vec<u8>,
    /// C++ 零成本异常: 本函数 LSDA 在 `.gcc_except_table` 里的起始偏移。
    /// `Some` 时 FDE 必须引用带 `zPLR` 增强的 CIE 并在末尾写入 LSDA 字段;
    /// `None` 时仍用旧的 `zR` CIE (零开销: 不影响无异常处理的函数)。
    pub lsda_offset: Option<u64>,
}

impl FuncFrame {
    /// 构造一个无 CFI 信息的 FuncFrame (仅 PC + size).
    pub fn new(pc: u64, size: u32) -> Self {
        Self {
            pc,
            size,
            cfi_ops: Vec::new(),
            lsda_offset: None,
        }
    }
    /// 构造带 CFI ops 的 FuncFrame.
    pub fn with_cfi(pc: u64, size: u32, cfi_ops: Vec<u8>) -> Self {
        Self {
            pc,
            size,
            cfi_ops,
            lsda_offset: None,
        }
    }
    /// 同上并带上 LSDA 偏移 (需要 `zPLR` CIE 与 FDE LSDA 字段)。
    pub fn with_lsda(pc: u64, size: u32, cfi_ops: Vec<u8>, lsda_offset: u64) -> Self {
        Self {
            pc,
            size,
            cfi_ops,
            lsda_offset: Some(lsda_offset),
        }
    }
}

/// `.eh_frame` 里需要链接期解析的字段。
///
/// 目标地址在汇编期不可知 (函数会被移到最终 `.text` 里, LSDA 在另一个节),
/// 必须像 GCC 一样以重定位表达: pc 字段 = PC32 vs `.text` 节符号 + 函数偏移,
/// LSDA 字段 = PC32 vs `.gcc_except_table` 节符号 + LSDA 偏移,
/// personality = PC32 vs `DW.ref.__gxx_personality_v0`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EhRelTarget {
    /// `.text` 节符号 (addend = 函数在 .text 内的偏移)
    TextSection,
    /// `.gcc_except_table` 节符号 (addend = LSDA 在该节内的偏移)
    ExceptTableSection,
    /// `DW.ref.__gxx_personality_v0` 全局符号 (addend = 0)
    PersonalitySlot,
}

/// `.eh_frame` 的一条重定位 (偏移相对 `.eh_frame` 节本身)。
#[derive(Debug, Clone, Copy)]
pub struct EhFrameRela {
    pub offset: u64,
    pub target: EhRelTarget,
    pub addend: i64,
}

/// 一个完整的 `.eh_frame` 镜像: 字节 + 重定位。
#[derive(Debug, Clone, Default)]
pub struct EhFrameImage {
    pub bytes: Vec<u8>,
    pub relocs: Vec<EhFrameRela>,
}

/// personality 槽名 (GCC 同构): 该全局符号存的是 `&__gxx_personality_v0`。
pub const GXX_PERSONALITY_SLOT: &str = "DW.ref.__gxx_personality_v0";

/// 生成 x86_64 的 `.eh_frame`, 含 C++ 零成本异常所需的 `zPLR` 增强与重定位。
///
/// 与 GCC 产物逐字段对齐 (`readelf --debug-dump=frames` / `-r` 可直接比对):
///
/// - 两个 CIE: `zR` (无 LSDA 的函数) 与 `zPLR` (有 LSDA 的函数)。FDE 只能引用
///   它之前的 CIE, 所先先出 `zR` 再出 `zPLR`。
/// - `zPLR` 的 augmentation data = `[P 编码 0x9b, P 值 sdata4(PC32 重定位),
///   L 编码 0x1b, R 编码 0x1b]` (顺串与 g++ 一致: 先 personality, 后 L/R 编码字节)。
/// - FDE augmentation data = LSDA 指针本身 (编码由 CIE 的 L 字节描述), 所
///   augmentation data length = 4。
pub fn build_eh_frame_linked(frames: &[FuncFrame]) -> EhFrameImage {
    let arch = ArchKind::X86_64;
    let mut out = EhFrameImage::default();
    let eh = &mut out.bytes;

    // CIE #1: "zR" (无 LSDA)
    let cie_plain_pos = eh.len();
    push_cie(eh, b"zR", arch, false, &mut out.relocs);

    // CIE #2: "zPLR" (有 LSDA, 带 personality)
    // 只在确实有带 LSDA 的函数时才发射: 纯 C 模块不该凭空依赖
    // `DW.ref.__gxx_personality_v0` 这个 libstdc++ 符号。
    let cie_lsda_pos = if frames.iter().any(|f| f.lsda_offset.is_some()) {
        push_cie(eh, b"zPLR", arch, true, &mut out.relocs)
    } else {
        cie_plain_pos
    };

    for func in frames {
        let cie_pos = if func.lsda_offset.is_some() {
            cie_lsda_pos
        } else {
            cie_plain_pos
        };
        push_fde(eh, func, cie_pos, &mut out.relocs);
    }
    out
}

/// 发射一个 CIE, 返回它在节内的起始偏移。
fn push_cie(
    eh: &mut Vec<u8>,
    augmentation: &[u8],
    arch: ArchKind,
    with_personality: bool,
    relocs: &mut Vec<EhFrameRela>,
) -> usize {
    let cie_len_pos = eh.len();
    eh.extend_from_slice(&[0u8; 4]); // length 占位
    eh.extend_from_slice(&0u32.to_le_bytes()); // CIE id = 0 (LSB .eh_frame 约定)
    eh.push(1); // version
    eh.extend_from_slice(augmentation); // "zR" / "zPLR" (无结尾 0, 下面是显式 NUL)
    eh.push(0); // null-terminate augmentation
    write_uleb128(eh, 1); // code_alignment_factor
    write_sleb128_value(eh, -8); // data_alignment_factor
    write_uleb128(eh, arch.dwarf_reg_ra() as u64); // return address column
                                                   // augmentation data (先算长度): zPLR = L 编码? 顺序与 g++ 一致:
                                                   //   [P 编码字节, P 值(4B), L 编码字节(0x1b), R 编码字节(0x1b)]
                                                   //   zR           = [R 编码字节(0x1b)]
    let aug_data_len_pos = eh.len();
    if with_personality {
        eh.push(7); // augmentation data length
        eh.push(0x9b); // personality 编码: pcrel | indirect | sdata4
        let p_pos = eh.len() as u64;
        eh.extend_from_slice(&0i32.to_le_bytes()); // DW.ref.__gxx_personality_v0 - P
        relocs.push(EhFrameRela {
            offset: p_pos,
            target: EhRelTarget::PersonalitySlot,
            addend: 0,
        });
        eh.push(0x1b); // LSDA 字段编码: pcrel | sdata4
        eh.push(0x1b); // FDE PC 字段编码: pcrel | sdata4
    } else {
        eh.push(1);
        eh.push(0x1b);
    }
    let _ = aug_data_len_pos;
    // CIE 的**初始行** (initial_instructions): 与 GCC 逐字节一致地建立
    // `CFA = rsp + 8` 与 `ret.addr @ CFA-8`。这不是可省的样板: FDE 里的
    // `DW_CFA_def_cfa(r13, 16)` 只接管 CFA 规则, 返回地址列 (16) 的保存位置
    // 仍要从这一行继承; 缺了它, 展开器只能用上一帧的 CFA 去猜 rip 的位置,
    // 穿越一个**本帧不抛异常**的中间帧 (无 LSDA 的函数) 时就会拿到错的返回
    // 地址并在 libgcc_s 里 SEGV (实测: `void ff(){throw 9;}` + 外层 catch)。
    eh.push(DW_CFA_def_cfa);
    write_uleb128(eh, 7); // rsp
    write_uleb128(eh, 8);
    // DW_CFA_offset = 0x80 | 列号, 操作数 = uleb(偏移因子个数, 数据对齐因子为 -8)
    eh.push(DW_CFA_offset | arch.dwarf_reg_ra());
    write_uleb128(eh, 1);
    // 下一个记录 (FDE) 起点需 4 字节对齐 (相对本节)
    while !(eh.len() - cie_len_pos - 4).is_multiple_of(4) {
        eh.push(0);
    }
    let cie_len = (eh.len() - cie_len_pos - 4) as u32;
    eh[cie_len_pos..cie_len_pos + 4].copy_from_slice(&cie_len.to_le_bytes());
    cie_len_pos
}

/// 发射一个 FDE (引用 `cie_pos` 处的 CIE)。
fn push_fde(eh: &mut Vec<u8>, func: &FuncFrame, cie_pos: usize, relocs: &mut Vec<EhFrameRela>) {
    let fde_start = eh.len();
    eh.extend_from_slice(&[0u8; 4]); // length 占位
                                     // CIE_pointer: 与 GCC 逐字节一致 = **本字段地址 - CIE 起始** (对前面的 CIE
                                     // 恒为正, 读方用 `cie = 本字段地址 - 值` 还原)。写成负值会让展开器算到节外
                                     // 地址并在读 CIE 时 SEGV。
    let cie_ptr = ((fde_start + 4) as i64 - cie_pos as i64) as u32;
    eh.extend_from_slice(&cie_ptr.to_le_bytes());
    // initial location: pcrel sdata4, 所以值 = func.pc - 本字段地址 —— 由链接器
    // 完成: PC32 vs `.text` 节符号, addend = 函数在 .text 内的偏移。
    let pc_pos = eh.len() as u64;
    eh.extend_from_slice(&0i32.to_le_bytes());
    relocs.push(EhFrameRela {
        offset: pc_pos,
        target: EhRelTarget::TextSection,
        addend: func.pc as i64,
    });
    // address range: 同一节内的常量差, 无需重定位
    eh.extend_from_slice(&(func.size as u64).to_le_bytes()[..4]);
    match func.lsda_offset {
        Some(lsda) => {
            eh.push(4); // augmentation data length (只有一个 LSDA 字段)
            let lsda_pos = eh.len() as u64;
            eh.extend_from_slice(&0i32.to_le_bytes());
            relocs.push(EhFrameRela {
                offset: lsda_pos,
                target: EhRelTarget::ExceptTableSection,
                addend: lsda as i64,
            });
        },
        None => {
            eh.push(0); // augmentation data length = 0
        },
    }
    if !func.cfi_ops.is_empty() {
        eh.extend_from_slice(&func.cfi_ops);
    }
    // 每条记录按 8 字节对齐
    while !eh.len().is_multiple_of(8) {
        eh.push(0);
    }
    let fde_len = (eh.len() - fde_start - 4) as u32;
    eh[fde_start..fde_start + 4].copy_from_slice(&fde_len.to_le_bytes());
}

/// sleb128 (供 CIE 的 data_alignment_factor = -8 使用)。
fn write_sleb128_value(out: &mut Vec<u8>, mut v: i64) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        let done = (v == 0 && b & 0x40 == 0) || (v == -1 && b & 0x40 != 0);
        out.push(if done { b } else { b | 0x80 });
        if done {
            break;
        }
    }
}

/// 类型编码（DWARF DW_AT_encoding）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeEncoding {
    Address = 0x01,
    Boolean = 0x02,
    Float = 0x04,
    Signed = 0x05,
    SignedChar = 0x06,
    Unsigned = 0x07,
    UnsignedChar = 0x08,
}

/// DWARF 类型描述
#[derive(Debug, Clone)]
pub struct DwarfType {
    pub name: String,
    pub byte_size: u64,
    pub kind: DwarfTypeKind,
}

#[derive(Debug, Clone)]
pub enum DwarfTypeKind {
    Base(TypeEncoding),
    Pointer(Box<DwarfType>),
    Const(Box<DwarfType>),
    Volatile(Box<DwarfType>),
    Restrict(Box<DwarfType>),
    Struct {
        members: Vec<DwarfMember>,
    },
    Union {
        members: Vec<DwarfMember>,
    },
    Array {
        element: Box<DwarfType>,
        count: u64,
    },
    Func {
        ret: Box<DwarfType>,
        params: Vec<DwarfType>,
    },
    Enum {
        members: Vec<(String, i128)>,
        underlying: Box<DwarfType>,
    },
    Typedef {
        alias: String,
        target: Box<DwarfType>,
    },
    /// C++ class: 类似 struct 但使用 DW_TAG_class_type,
    /// 可包含继承关系和多态信息.
    Class {
        members: Vec<DwarfMember>,
        bases: Vec<DwarfInheritance>,
        vtable_count: u32,
    },
    Void,
}

/// C++ 继承信息 (DW_TAG_inheritance).
#[derive(Debug, Clone)]
pub struct DwarfInheritance {
    /// 基类类型
    pub base_type: DwarfType,
    /// 基类在派生类中的字节偏移
    pub offset: u64,
    /// 是否虚继承
    pub is_virtual: bool,
    /// 访问说明符: 1=public, 2=protected, 3=private
    pub access: u8,
}

#[derive(Debug, Clone)]
pub struct DwarfMember {
    pub name: String,
    pub offset_bits: u64,
    /// 位域宽度: 0 表示非位域, > 0 表示该成员是位域且宽 bit_size 位.
    /// 位域场景下 offset_bits 表示起始 bit 偏移, byte_size 由编译器
    /// 布局决定, DWARF 用 DW_AT_bit_size + DW_AT_bit_offset 描述.
    pub bit_size: u32,
    pub ty: DwarfType,
}

impl DwarfMember {
    /// 构造非位域成员
    pub fn regular(name: impl Into<String>, offset_bits: u64, ty: DwarfType) -> Self {
        Self {
            name: name.into(),
            offset_bits,
            bit_size: 0,
            ty,
        }
    }
    /// 构造位域成员: offset_bits 为字段起始 bit 偏移, bit_size 为字段宽度
    pub fn bitfield(
        name: impl Into<String>,
        offset_bits: u64,
        bit_size: u32,
        ty: DwarfType,
    ) -> Self {
        Self {
            name: name.into(),
            offset_bits,
            bit_size,
            ty,
        }
    }
}

/// 参数/变量的位置描述 (DWARF DW_AT_location 表达式)
/// GDB 用此信息在调试时定位对象在栈帧 / 寄存器里的位置
#[derive(Debug, Clone, Copy)]
pub struct DwarfParamLocation {
    /// DWARF 表达式操作码: DW_OP_fbreg (0x91)、DW_OP_call_frame_cfa (0x9c)，
    /// 或 `DW_OP_reg0 + n`（0x50..0x6f，寄存器家；此时 `offset` 参不参与编码）。
    pub op: u8,
    /// 偏移量 (sleb128 编码): 相对帧基址或 CFA 的字节偏移；寄存器家时为 0
    pub offset: i64,
}

impl DwarfParamLocation {
    /// 构造 DW_OP_fbreg 位置 (相对帧基址)
    pub fn fbreg(offset: i64) -> Self {
        Self {
            op: DW_OP_fbreg,
            offset,
        }
    }
    /// 构造 DW_OP_call_frame_cfa + offset 位置
    pub fn cfa(offset: i64) -> Self {
        Self {
            op: DW_OP_call_frame_cfa,
            offset,
        }
    }
    /// 构造一个**寄存器家**的位置：`dwarf_reg` 是 DWARF 寄存器号（不是硬件编码）。
    ///
    /// 以前 DWARF 只会发栈槽位置（`DW_OP_fbreg`），所以
    /// `src/ssa/regalloc.rs` 在 `-g` 下必须禁止寄存器家（否则调试器读一个从未写过的槽）。
    /// 号与硬件编码的换算不在这里（见 `hw_reg_to_dwarf`）。
    pub fn reg(dwarf_reg: u8) -> Self {
        Self {
            op: DW_OP_reg0 + dwarf_reg,
            offset: 0,
        }
    }

    /// 本位置是不是寄存器家（调试器侧与用例都要能问这一句，而不是各自看 `op` 落在哪个区间）。
    pub fn is_register(&self) -> bool {
        self.op >= DW_OP_reg0 && self.op <= DW_OP_reg31
    }

    /// 本位置里的 DWARF 寄存器号（非寄存器家返回 None）
    pub fn register(&self) -> Option<u8> {
        if self.is_register() {
            Some(self.op - DW_OP_reg0)
        } else {
            None
        }
    }

    /// 把表达式字节编入 `out`（不含 `exprloc` 的长度前缀，那由 `write_location_expr` 写）。
    ///
    /// `DW_OP_reg0..reg31` 是**单字节、无操作数**的；而 fbreg / call_frame_cfa 后面跟一条
    /// sleb128。两者形状不同，所以下面按 `op` 分岔而不是统一发一个偏移（那会多发 1 字节，
    /// 长度与内容不一致就仍旧错位）。
    /// `Result<(), ()>` 是刻意的：这里只有「成功 / 偏移或形状不支持」两种结局，
    /// 调用方要把整个表达式退回旧路径，不需要区分原因（也没有可展示的文本）。
    #[allow(clippy::result_unit_err)]
    pub fn encode_into(&self, out: &mut Vec<u8>) -> Result<(), ()> {
        out.push(self.op);
        if self.is_register() {
            // reg0..reg31 无操作数；再高的号得走 DW_OP_regx（本 target 今天用不到）
            return Ok(());
        }
        match self.op {
            DW_OP_fbreg | DW_OP_call_frame_cfa => {
                write_sleb128(out, self.offset);
                Ok(())
            },
            DW_OP_plus_uconst => {
                write_uleb128(out, self.offset.max(0) as u64);
                Ok(())
            },
            _ => Err(()),
        }
    }
}

/// 一段 PC 区间上的位置描述（loclist 的一条）。`begin_pc`/`end_pc` 用与
/// `DW_AT_low_pc` 同一套的**代码 buffer 绝对偏移**，换算成可重定位的形态在发射时做
/// （见 `emit_local_var_die`：DWARF4 逐条挂函数符号 reloc，DWARF5 按 CU 基址取相对量）。
#[derive(Debug, Clone, Copy)]
pub struct DwarfLocRange {
    pub begin_pc: u64,
    pub end_pc: u64,
    pub loc: DwarfParamLocation,
}

/// 局部变量描述 (函数或词法块内的变量)
#[derive(Debug, Clone)]
pub struct DwarfLocalVar {
    pub name: String,
    /// 用 `Arc` 共享而不是内联整棵类型树：`ast_type_to_dwarf` 对 `struct T` 会把成员表
    /// 完整展开（`sqlite3.c` 里单个 `struct Parse`/`Vdbe` 展开就是上百 KB），而同一种类型
    /// 会在成千上万个局部变量里重复出现 —— 内联拷贝实测把 `-g` 编译推到 6GB 以上。
    /// 共享后每个变量只多一份指针，DWARF 侧的 `ensure_type_die` 本来就按名字去重，
    /// 产物逐字节不变。
    pub ty: std::sync::Arc<DwarfType>,
    /// DWARF 位置表达式 (DW_OP_fbreg offset 等)
    pub location: DwarfParamLocation,
    /// **分段位置**（loclist）。空或单条 ⇒ 仍按 `location` 发 `DW_FORM_exprloc`，与今天
    /// 逐字节相同；多于一 ⇒ 发 `DW_FORM_sec_offset` 指向 `.debug_loc`(v4)/`.debug_loclists`(v5)。
    ///
    /// 为什么需要它：`location` 只能对一个函数说一个位置，而家搬过家（区内家推迟存出那段
    /// 区间里内存在家里而不是在栈槽上）时，单 `loc` 就是让调试器读一个它从未写过的地方。
    pub ranges: Vec<DwarfLocRange>,
    pub decl_line: u32,
}

/// 词法块描述 (C 语言 {} 作用域)
/// GDB 用 DW_TAG_lexical_block 识别局部变量可见范围
#[derive(Debug, Clone)]
pub struct DwarfLexicalBlock {
    /// 块起始 PC
    pub low_pc: u64,
    /// 块结束 PC
    pub high_pc: u64,
    /// 块内局部变量
    pub variables: Vec<DwarfLocalVar>,
}

/// 函数作用域信息（用于 DWARF DIEs + GDB index）
#[derive(Debug, Clone)]
pub struct DwarfFuncInfo {
    pub name: String,
    pub linkage_name: Option<String>,
    pub low_pc: u64,
    pub high_pc: u64,
    pub decl_line: u32,
    pub decl_file_idx: u16,
    pub return_type: DwarfType,
    pub params: Vec<(String, DwarfType)>,
    /// 参数位置信息 (与 params 对应, 为空时不生成 DW_AT_location)
    pub param_locations: Vec<DwarfParamLocation>,
    /// 函数直接作用域内的局部变量 (不在任何嵌套词法块内)
    pub local_vars: Vec<DwarfLocalVar>,
    /// 嵌套词法块 (if/for/while {} 等)
    pub lexical_blocks: Vec<DwarfLexicalBlock>,
    pub is_external: bool,
    pub is_inline: bool,
    pub is_declaration: bool,
}

/// 全局变量信息（用于 DWARF DW_TAG_variable）
#[derive(Debug, Clone)]
pub struct DwarfGlobalInfo {
    pub name: String,
    pub linkage_name: Option<String>,
    pub ty: DwarfType,
    pub decl_line: u32,
    pub decl_file_idx: u16,
    pub is_external: bool,
}

/// 一次完整 DWARF 编译单元的输入
#[derive(Debug, Clone)]
pub struct CompileUnit {
    pub source_name: String,
    pub comp_dir: Option<String>,
    pub producer: String,
    pub language: u16, // DW_LANG_C99 = 12
    pub functions: Vec<DwarfFuncInfo>,
    pub globals: Vec<DwarfGlobalInfo>,
    pub types: Vec<DwarfType>,
    pub line_entries: Vec<LineEntry>,
    pub line_files: Vec<String>,
    pub line_dirs: Vec<String>,
    /// 第一条 line_entry 处的 PC（用于 DW_AT_low_pc 兜底）
    pub low_pc: u64,
    /// 最后一条 line_entry 处的 PC（用于 DW_AT_high_pc 兜底）
    pub high_pc: u64,
    /// 函数 PC 列表（供 .debug_aranges）
    pub func_ranges: Vec<(u64, u64)>,
    /// FDE CFI 行（CFA 推进 / 寄存器保存）
    pub cfi_rows: Vec<CfiRow>,
}

/// 单行 CFI（供 .debug_frame 真实指令流）
#[derive(Debug, Clone, Copy)]
pub struct CfiRow {
    /// 触发该规则的 PC（相对 CU 起始 PC）
    pub pc: u64,
    /// CFA 寄存器（DWARF regno）
    pub cfa_reg: u8,
    /// CFA 偏移
    pub cfa_off: i32,
    /// 已保存的寄存器表：(regno, offset_from_cfa)
    pub saved: &'static [(u8, i32)],
}

/// 全部调试节（一次性产出）
#[derive(Debug, Clone, Default)]
pub struct DebugSections {
    // 主 DWARF 节
    pub abbrev: Vec<u8>,
    pub info: Vec<u8>,
    pub line: Vec<u8>,
    pub str: Vec<u8>,
    pub aranges: Vec<u8>,
    pub frame: Vec<u8>,
    pub ranges: Vec<u8>,
    /// `.debug_loc`（DWARF4 分段位置表）。只有真有「一个变量多段位置」时才非空 ⇒
    /// 不开 loclist 时不会多发明一个节（不动 -g 产物的节表形状）。
    pub loc: Vec<u8>,
    // 索引类
    pub pubnames: Vec<u8>,
    pub pubtypes: Vec<u8>,
    pub names: Vec<u8>,
    // 宏 / 范围
    pub macro_: Vec<u8>,
    pub loclists: Vec<u8>,
    pub rnglists: Vec<u8>,
    // DWARF v5 新增节
    pub str_offsets: Vec<u8>,
    pub addr: Vec<u8>,
    pub line_str: Vec<u8>,
    // split-dwarf 副节
    pub info_dwo: Vec<u8>,
    pub abbrev_dwo: Vec<u8>,
    pub str_dwo: Vec<u8>,
    pub line_dwo: Vec<u8>,
    pub macro_dwo: Vec<u8>,
    pub rnglists_dwo: Vec<u8>,
    pub loclists_dwo: Vec<u8>,
    pub skeleton: Vec<u8>,
    pub skeleton_type: Vec<u8>,
    /// `.debug_loc` 里 begin/end 的重定位：`(节内偏移, 函数符号, 函数内偏移加数)`。
    pub loc_relocs: Vec<(u64, String, i64)>,
    // BTF
    pub btf: Vec<u8>,
    // .BTF.ext (func_info + line_info for BPF verifier)
    pub btf_ext: Vec<u8>,
    // .debug_info relocations: (offset_in_section, symbol_name)
    pub debug_info_relocs: Vec<(u64, String)>,
    // .debug_line relocations: (offset_in_section, symbol_name)
    pub debug_line_relocs: Vec<(u64, String)>,
    // .debug_aranges relocations: (offset_in_section, symbol_name)
    pub debug_aranges_relocs: Vec<(u64, String)>,
}

impl DebugSections {
    /// 把 .debug_* 节转为 ElfSection 列表（供 codegen 注册）
    pub fn to_elf_sections(&self, split_dwarf: bool) -> Vec<ElfSection> {
        let mut v = vec![];
        let push = |v: &mut Vec<ElfSection>, name: &str, data: &[u8], alloc: bool| {
            if data.is_empty() {
                return;
            }
            v.push(ElfSection {
                name: name.to_string(),
                data: data.to_vec(),
                ty: SHT_PROGBITS,
                flags: if alloc { SHF_ALLOC } else { 0 },
                align: 1,
                group_name: None,
            });
        };
        push(&mut v, ".debug_abbrev", &self.abbrev, false);
        push(&mut v, ".debug_info", &self.info, false);
        push(&mut v, ".debug_line", &self.line, false);
        push(&mut v, ".debug_str", &self.str, false);
        push(&mut v, ".debug_aranges", &self.aranges, false);
        // .debug_frame 仅为 gdb DWARF 调试使用, 不需被加载器装入内存, 不加 SHF_ALLOC.
        // (之前在 .debug_frame 加 SHF_ALLOC, ld 在尝试映射时发现其不在任何 LOAD
        // 段中, 报 “PHDR segment not covered by LOAD segment”.)
        push(&mut v, ".debug_frame", &self.frame, false);
        push(&mut v, ".debug_ranges", &self.ranges, false);
        push(&mut v, ".debug_pubnames", &self.pubnames, false);
        push(&mut v, ".debug_pubtypes", &self.pubtypes, false);
        push(&mut v, ".debug_names", &self.names, false);
        push(&mut v, ".debug_macro", &self.macro_, false);
        push(&mut v, ".debug_loclists", &self.loclists, false);
        // DWARF4 的分段位置表。`push` 对空数据直接跳过 ⇒ 没有分段位置时一节也不发明。
        push(&mut v, ".debug_loc", &self.loc, false);
        push(&mut v, ".debug_rnglists", &self.rnglists, false);
        // DWARF v5 新增节
        push(&mut v, ".debug_str_offsets", &self.str_offsets, false);
        push(&mut v, ".debug_addr", &self.addr, false);
        push(&mut v, ".debug_line_str", &self.line_str, false);
        if split_dwarf {
            push(&mut v, ".debug_info.dwo", &self.info_dwo, false);
            push(&mut v, ".debug_abbrev.dwo", &self.abbrev_dwo, false);
            push(&mut v, ".debug_str.dwo", &self.str_dwo, false);
            push(&mut v, ".debug_line.dwo", &self.line_dwo, false);
            push(&mut v, ".debug_macro.dwo", &self.macro_dwo, false);
            push(&mut v, ".debug_rnglists.dwo", &self.rnglists_dwo, false);
            push(&mut v, ".debug_loclists.dwo", &self.loclists_dwo, false);
            push(&mut v, ".debug_types", &self.skeleton_type, false);
        }
        v
    }
}

// DWARF v4/v5 常量（tag / attribute / form / opcode）
//
// 这些常量名严格遵循 DWARF v4/v5 规范原文, 例如 DW_TAG_array_type /
// DW_CFA_def_cfa_offset_sf 等, 故全部标 `non_upper_case_globals` 抑制
// 命名风格告警。改写为 Rust 风格 ALL_CAPS 会丢失与规范章节的对应关系,
// 不利于调试. -- 2026-07-21
#[allow(non_upper_case_globals)]
const DW_TAG_array_type: u16 = 0x01;
const DW_TAG_class_type: u16 = 0x02;
const DW_TAG_enumeration_type: u16 = 0x04;
const DW_TAG_formal_parameter: u16 = 0x05;
const DW_TAG_lexical_block: u16 = 0x0b;
const DW_TAG_member: u16 = 0x0d;
const DW_TAG_pointer_type: u16 = 0x0f;
const DW_TAG_compile_unit: u16 = 0x11;
const DW_TAG_structure_type: u16 = 0x13;
const DW_TAG_subroutine_type: u16 = 0x15;
const DW_TAG_typedef: u16 = 0x16;
const DW_TAG_union_type: u16 = 0x17;
const DW_TAG_unspecified_parameters: u16 = 0x18;
const DW_TAG_subrange_type: u16 = 0x21;
const DW_TAG_base_type: u16 = 0x24;
const DW_TAG_const_type: u16 = 0x26;
const DW_TAG_enumerator: u16 = 0x28;
const DW_TAG_variable: u16 = 0x34;
const DW_TAG_volatile_type: u16 = 0x23;
const DW_TAG_restrict_type: u16 = 0x25;
const DW_TAG_subprogram: u16 = 0x2e;
const DW_TAG_inheritance: u16 = 0x18;

const DW_AT_name: u16 = 0x03;
const DW_AT_byte_size: u16 = 0x0b;
const DW_AT_encoding: u16 = 0x3e;
const DW_AT_type: u16 = 0x49;
const DW_AT_stmt_list: u16 = 0x10;
const DW_AT_low_pc: u16 = 0x11;
const DW_AT_high_pc: u16 = 0x12;
const DW_AT_language: u16 = 0x13;
const DW_AT_comp_dir: u16 = 0x1b;
const DW_AT_producer: u16 = 0x25;
const DW_AT_external: u16 = 0x3f;
const DW_AT_inline: u16 = 0x20;
const DW_AT_declaration: u16 = 0x3c;
const DW_AT_specification: u16 = 0x47;
const DW_AT_upper_bound: u16 = 0x2f;
const DW_AT_count: u16 = 0x37;
const DW_AT_data_member_location: u16 = 0x38;
const DW_AT_bit_size: u16 = 0x0d;
const DW_AT_bit_offset: u16 = 0x0e;
const DW_AT_call_file: u16 = 0x57;
const DW_AT_call_line: u16 = 0x58;
const DW_AT_linkage_name: u16 = 0x6e;
const DW_AT_location: u16 = 0x02;
/// 变量的 `DW_OP_fbreg` 的基准。DWARF 里它是 **subprogram** 的属性（不是变量 DIE 的），
/// 缺了它 gdb 会说「Could not find the frame base」并且拒读任何 fbreg 定位的局部。
/// 数值 0x40。**不靠记忆也不靠猜测**：本仓从 gcc 自己发出的 `.debug_abbrev` 字节里解出来
/// （subprogram 那条 abbrev 的属性顺序与 readelf 打印的名字逐位对齐：`3f` external、
/// `03` name、`3a` decl_file、`3b` decl_line、`39` decl_column、`27` prototyped、`49` type、
/// `11` low_pc、`12` high_pc，紧接的就是 `40` = frame_base）。猜错过一次：`0x0a` 是
/// `DW_AT_subscr_data`、`0x1d` 是 `DW_AT_containing_type`，而 readelf **照它自己的表**
/// 解成另一个属性名，不报任何错 —— 这种错只能靠对拍工具链的真实字节而不是 记性。
const DW_AT_frame_base: u16 = 0x40;
const DW_AT_const_value: u16 = 0x1c;
const DW_AT_decl_file: u16 = 0x3a;
const DW_AT_decl_line: u16 = 0x3b;
const DW_AT_GNU_dwo_id: u16 = 0x2130;
const DW_AT_GNU_dwo_name: u16 = 0x2131;
const DW_AT_GNU_all_call_sites: u16 = 0x2117;
const DW_AT_visibility: u16 = 0x33;
const DW_AT_virtuality: u16 = 0x4c;
const DW_AT_vtable_elem_count: u16 = 0x6f;

const DW_FORM_addr: u16 = 0x01;
const DW_FORM_data1: u16 = 0x0b;
const DW_FORM_data2: u16 = 0x05;
const DW_FORM_data4: u16 = 0x06;
const DW_FORM_data8: u16 = 0x07;
const DW_FORM_string: u16 = 0x08;
const DW_FORM_strp: u16 = 0x0e;
const DW_FORM_ref4: u16 = 0x13;
const DW_FORM_flag_present: u16 = 0x19;
const DW_FORM_sec_offset: u16 = 0x17;
const DW_FORM_flag: u16 = 0x0c;
const DW_FORM_exprloc: u16 = 0x18;
const DW_FORM_ref8: u16 = 0x14;
const DW_FORM_ref1: u16 = 0x11;
const DW_FORM_ref_udata: u16 = 0x0f;

// DWARF expression opcodes (DW_OP_*)
const DW_OP_fbreg: u8 = 0x91;
const DW_OP_call_frame_cfa: u8 = 0x9c;
const DW_OP_plus_uconst: u8 = 0x23;
// 寄存器家：DW_OP_reg0..DW_OP_reg31 是 0x50..0x6f（单字节，无操作数）
const DW_OP_reg0: u8 = 0x50;
const DW_OP_reg31: u8 = 0x6f;

const DW_LNS_extended_op: u8 = 0x00;
const DW_LNS_copy: u8 = 0x01;
const DW_LNS_advance_pc: u8 = 0x02;
const DW_LNS_advance_line: u8 = 0x03;
const DW_LNS_set_file: u8 = 0x04;
const DW_LNS_set_column: u8 = 0x05;
const DW_LNS_negate_stmt: u8 = 0x06;
const DW_LNS_set_basic_block: u8 = 0x07;
const DW_LNS_const_add_pc: u8 = 0x08;
const DW_LNS_fixed_advance_pc: u8 = 0x09;
const DW_LNS_set_prologue_end: u8 = 0x0a;
const DW_LNS_set_epilogue_begin: u8 = 0x0b;
const DW_LNS_set_isa: u8 = 0x0c;

const DW_LNE_end_sequence: u8 = 0x01;
const DW_LNE_set_address: u8 = 0x02;
const DW_LNE_define_file: u8 = 0x03;
const DW_LNE_set_discriminator: u8 = 0x04;

const DW_LNCT_path: u16 = 0x01;
const DW_LNCT_directory_index: u16 = 0x02;
const DW_LNCT_timestamp: u16 = 0x03;
const DW_LNCT_size: u16 = 0x05;

const DW_INL_declared_inlined: u8 = 3;
const DW_INL_inlined: u8 = 1;
const DW_INL_declared_not_inlined: u8 = 2;
const DW_INL_not_inlined: u8 = 0;

const DW_CHILDREN_no: u8 = 0x00;
const DW_CHILDREN_yes: u8 = 0x01;

const DW_LANG_C99: u16 = 12;
const DW_LANG_C11: u16 = 29;
const DW_LANG_C17: u16 = 31;

// DWARF v5 unit type (DW_UT_*)
const DW_UT_compile: u8 = 0x01;

// DWARF v5 new forms
const DW_FORM_strx1: u16 = 0x25;
const DW_FORM_strx2: u16 = 0x26;
const DW_FORM_strx4: u16 = 0x28;
const DW_FORM_addrx1: u16 = 0x29;
const DW_FORM_addrx2: u16 = 0x2a;
const DW_FORM_addrx4: u16 = 0x2c;
const DW_FORM_line_strp: u16 = 0x1f;

// DWARF v5 new attributes
const DW_AT_str_offsets_base: u16 = 0x72;
const DW_AT_addr_base: u16 = 0x73;
const DW_AT_rnglists_base: u16 = 0x74;
const DW_AT_loclists_base: u16 = 0x75;
const DW_AT_line_str: u16 = 0x76;

// DWARF v5 line number content types (DW_LNCT_*)
// DW_LNCT_path and DW_LNCT_directory_index already defined above
// DWARF v5 uses DW_FORM_string for inline directory/file entries

// DWARF v5 .debug_line header entry format
// DW_FORM_string for directory/file entries in v5 line program

// CFI opcodes (DW_CFA_*)
const DW_CFA_extended: u8 = 0x00;
const DW_CFA_advance_loc: u8 = 0x40;
const DW_CFA_offset: u8 = 0x80;
const DW_CFA_restore: u8 = 0xc0;
const DW_CFA_nop: u8 = 0x00;
const DW_CFA_set_loc: u8 = 0x01;
const DW_CFA_advance_loc1: u8 = 0x02;
const DW_CFA_advance_loc2: u8 = 0x03;
const DW_CFA_advance_loc4: u8 = 0x04;
const DW_CFA_offset_extended: u8 = 0x05;
const DW_CFA_restore_extended: u8 = 0x06;
const DW_CFA_undefined: u8 = 0x07;
const DW_CFA_same_value: u8 = 0x08;
const DW_CFA_register: u8 = 0x09;
const DW_CFA_remember_state: u8 = 0x0a;
const DW_CFA_restore_state: u8 = 0x0b;
const DW_CFA_def_cfa: u8 = 0x0c;
const DW_CFA_def_cfa_register: u8 = 0x0d;
const DW_CFA_def_cfa_offset: u8 = 0x0e;
const DW_CFA_def_cfa_expression: u8 = 0x0f;
const DW_CFA_expression: u8 = 0x10;
const DW_CFA_offset_extended_sf: u8 = 0x11;
const DW_CFA_def_cfa_sf: u8 = 0x12;
const DW_CFA_def_cfa_offset_sf: u8 = 0x13;
const DW_CFA_val_offset: u8 = 0x14;
const DW_CFA_val_offset_sf: u8 = 0x15;
const DW_CFA_val_expression: u8 = 0x16;

const BTF_KIND_INT: u32 = 1;
const BTF_KIND_PTR: u32 = 2;
const BTF_KIND_ARRAY: u32 = 3;
const BTF_KIND_STRUCT: u32 = 4;
const BTF_KIND_UNION: u32 = 5;
const BTF_KIND_ENUM: u32 = 6;
const BTF_KIND_FWD: u32 = 7;
const BTF_KIND_TYPEDEF: u32 = 8;
const BTF_KIND_VOLATILE: u32 = 9;
const BTF_KIND_CONST: u32 = 10;
const BTF_KIND_RESTRICT: u32 = 11;
const BTF_KIND_FUNC: u32 = 12;
const BTF_KIND_FUNC_PROTO: u32 = 13;
const BTF_KIND_VAR: u32 = 14;
const BTF_KIND_DATASEC: u32 = 15;
const BTF_KIND_FLOAT: u32 = 16;
const BTF_KIND_DECL_TAG: u32 = 17;
const BTF_KIND_TYPE_TAG: u32 = 18;
const BTF_KIND_ENUM64: u32 = 19;

// LEB128 编码

fn write_uleb128(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let mut byte = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            break;
        }
    }
}

fn write_sleb128(out: &mut Vec<u8>, mut v: i64) {
    let mut more = true;
    while more {
        let mut byte = (v & 0x7f) as u8;
        v >>= 7;
        let sign_bit = (byte & 0x40) != 0;
        more = !((v == 0 && !sign_bit) || (v == -1 && sign_bit));
        if more {
            byte |= 0x80;
        }
        out.push(byte);
    }
}

// DWARF 字符串表

#[derive(Debug, Default, Clone)]
struct StringTable {
    data: Vec<u8>,
    map: std::collections::HashMap<String, u32>,
}

impl StringTable {
    fn new() -> Self {
        Self {
            data: vec![0u8],
            map: Default::default(),
        }
    }
    fn intern(&mut self, s: &str) -> u32 {
        if s.is_empty() {
            return 0;
        }
        if let Some(&off) = self.map.get(s) {
            return off;
        }
        let off = self.data.len() as u32;
        self.data.extend_from_slice(s.as_bytes());
        self.data.push(0);
        self.map.insert(s.to_string(), off);
        off
    }
    fn into_bytes(self) -> Vec<u8> {
        self.data
    }
}

// Abbrev 构造器

/// DWARF 缩写表 key: (tag code, children flag, [(attr, form), ...])
type AbbrevKey = (u16, u8, Vec<(u16, u16)>);

#[derive(Debug, Default, Clone)]
struct AbbrevBuilder {
    data: Vec<u8>,
    map: std::collections::HashMap<AbbrevKey, u32>,
    /// 已经分配的 entry index（1-based）
    next_index: u32,
}

impl AbbrevBuilder {
    /// 拿到或创建缩写（按 (tag, children, [(name, form), ...]) 唯一）
    /// 返回 entry index (1-based)
    fn get_or_create(&mut self, code: u16, children: u8, attrs: &[(u16, u16)]) -> u32 {
        let key = (code, children, attrs.to_vec());
        if let Some(&off) = self.map.get(&key) {
            // entry index = 该 entry 的首字节 uleb128 值
            // 由于 1-based 单调递增，可借助 self.data[off..] 解析；但简单做法：
            // 维护 next_index 即可
            return self.index_at(off);
        }
        let off = self.data.len() as u32;
        self.next_index += 1;
        let entry_idx = self.next_index;
        write_uleb128(&mut self.data, entry_idx as u64);
        write_uleb128(&mut self.data, code as u64);
        self.data.push(children);
        for &(n, f) in attrs {
            write_uleb128(&mut self.data, n as u64);
            write_uleb128(&mut self.data, f as u64);
        }
        // 终止: 0,0
        self.data.push(0);
        self.data.push(0);
        self.map.insert(key, off);
        entry_idx
    }
    /// 给定 entry offset, 解析首字节得到 1-based index
    fn index_at(&self, off: u32) -> u32 {
        // 由于每个 entry 写入的 entry_idx 是连续的 1-based 数字，
        // 这里通过 off 反推: 我们重新 uleb128 解码
        let mut v: u32 = 0;
        let mut shift = 0u32;
        let mut i = off as usize;
        loop {
            let b = self.data[i];
            i += 1;
            v |= ((b & 0x7f) as u32) << shift;
            if (b & 0x80) == 0 {
                break;
            }
            shift += 7;
        }
        v
    }
    fn into_bytes(mut self) -> Vec<u8> {
        // DWARF spec: abbreviation table must end with a 0x00 byte
        self.data.push(0x00);
        self.data
    }
}
