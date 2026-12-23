// src/codegen/elf.rs - ELF 生成器
//   ET_EXEC: 直接可执行的静态 ELF, 不需要 ld/glibc
//   ET_REL:  可重定位目标文件 (.o), 供 ld/gcc 链接
// 手写 ELF 头,最小必要代码。

#![allow(dead_code)]
// ELF 段头/节头序列化函数需传入多个字段, 允许超过 7
#![allow(clippy::too_many_arguments)]

// ELF 常量
pub const ELFMAG: [u8; 4] = [0x7f, b'E', b'L', b'F'];
pub const ELFCLASS64: u8 = 2;
pub const ELFDATA2LSB: u8 = 1;
pub const EV_CURRENT: u8 = 1;
pub const ET_REL: u16 = 1;
pub const ET_EXEC: u16 = 2;
pub const ET_DYN: u16 = 3;
pub const EM_X86_64: u16 = 62;
pub const EM_386: u16 = 3;
pub const EM_MIPS: u16 = 8;
pub const EM_ARM: u16 = 40;
pub const EM_AARCH64: u16 = 183;
pub const EM_RISCV: u16 = 243;

pub const ELFCLASS32: u8 = 1;
pub const ELFDATA2MSB: u8 = 2; // Big-endian (MIPS)

pub const PT_LOAD: u32 = 1;
pub const PT_DYNAMIC: u32 = 2;
pub const PT_INTERP: u32 = 3;
pub const PT_PHDR: u32 = 6;
pub const PT_TLS: u32 = 7;
pub const PT_GNU_STACK: u32 = 0x6474e551;
pub const PT_GNU_RELRO: u32 = 0x6474e552;
pub const PF_X: u32 = 1;
pub const PF_W: u32 = 2;
pub const PF_R: u32 = 4;

/// Section header flag: section is retained by --gc-sections even if no
/// explicit reference exists. Used by `__attribute__((retain))` and various
/// metadata sections (`.init`, `.fini`, `.init_array`, `.fini_array`, ...).
/// Defined by binutils since 2017; mirrors the constant in <elf.h>.
pub const SHF_GNU_RETAIN: u32 = 0x200000;

// 节类型
pub const SHT_NULL: u32 = 0;
pub const SHT_PROGBITS: u32 = 1;
pub const SHT_SYMTAB: u32 = 2;
pub const SHT_STRTAB: u32 = 3;
pub const SHT_RELA: u32 = 4;
pub const SHT_REL: u32 = 9;
pub const SHT_HASH: u32 = 5;
pub const SHT_DYNAMIC: u32 = 6;
pub const SHT_NOTE: u32 = 7;
pub const SHT_NOBITS: u32 = 8;
pub const SHT_DYNSYM: u32 = 11;
pub const SHT_INIT_ARRAY: u32 = 14;
pub const SHT_FINI_ARRAY: u32 = 15;
pub const SHT_PREINIT_ARRAY: u32 = 16;
pub const SHT_GROUP: u32 = 17;
/// `.gnu.hash` 的节类型（SHT_LOOS + 0x6ffffff6，GNU 扩展）。
/// 写成标准值，别再用占位数字：节头类型错会让 readelf/nm/objcopy 认不出该节。
pub const SHT_GNU_HASH: u32 = 0x6fff_fff6;
/// 目标相关属性段 (build attributes)。取值来自各自 psABI, 不是 gABI 通用值:
/// ld 靠它们做 target specific data 合并, 缺段/字段不符会直接
/// "failed to merge target specific data"。
/// 两个 arch 恰好共用同一个类型号 0x70000003 (binutils include/elf/arm.h 的
/// SHT_ARM_ATTRIBUTES 与 include/elf/riscv-attribute.h 的 SHT_RISCV_ATTRIBUTE),
/// 区分靠 e_machine; 写成别的值会让 ld 把该段当未知段, ARM 侧还会连带报
/// "relocations in generic ELF (EM: 40)" 而整体拒收这个 .o。
pub const SHT_RISCV_ATTRIBUTES: u32 = 0x7000_0003;
pub const SHT_ARM_ATTRIBUTES: u32 = 0x7000_0003;

// 节标志
pub const SHF_ALLOC: u32 = 2;
pub const SHF_EXECINSTR: u32 = 4;
pub const SHF_WRITE: u32 = 1;
pub const SHF_TLS: u32 = 0x400;
pub const SHF_COMPRESSED: u32 = 0x800;
/// SHF_EXCLUDE (0x80000000, GNU 扩展): 链接器丢弃该节，不计入孤儿处理。
/// 用于「表项必须占位（固定节号）但内容为空」的 `.tdata`/`.tbss`：
/// 只去 ALLOC 时 ld `--orphan-handling=error` 仍报 unplaced orphan section。
pub const SHF_EXCLUDE: u32 = 0x8000_0000;
pub const SHF_INFO_LINK: u32 = 0x40;
/// SHF_GROUP: section is a member of a COMDAT group
pub const SHF_GROUP: u32 = 0x200;
/// SHF_MERGE: section contains data that can be merged to eliminate
/// duplication. Used for string merge sections (.rodata.str) and
/// constant pool sections. The entry size is specified by sh_entsize.
pub const SHF_MERGE: u32 = 0x10;
/// SHF_STRINGS: section contains null-terminated strings. Always
/// used together with SHF_MERGE for string deduplication.
pub const SHF_STRINGS: u32 = 0x20;

// COMDAT group flags (first word of SHT_GROUP section)
pub const GRP_COMDAT: u32 = 0x1;
/// GRP_MASKOS / GRP_MASKPROC: reserved mask bits
pub const _GRP_MASKOS: u32 = 0x0ff00;
pub const _GRP_MASKPROC: u32 = 0xf0000000;

// 符号绑定
pub const STB_LOCAL: u8 = 0;
pub const STB_GLOBAL: u8 = 1;
pub const STB_WEAK: u8 = 2;

// 符号 visibility
pub const STV_DEFAULT: u8 = 0;
pub const STV_INTERNAL: u8 = 1;
pub const STV_HIDDEN: u8 = 2;
pub const STV_PROTECTED: u8 = 3;

// 符号类型
pub const STT_NOTYPE: u8 = 0;
pub const STT_FUNC: u8 = 2;
pub const STT_SECTION: u8 = 3;
pub const STT_OBJECT: u8 = 1;
pub const STT_TLS: u8 = 6;

// 特殊节索引
pub const SHN_UNDEF: u16 = 0;
pub const SHN_COMMON: u16 = 0xfff2;
pub const SHN_ABS: u16 = 0xfff1;

// x86-64 重定位类型
pub const R_X86_64_NONE: u32 = 0;
pub const R_X86_64_64: u32 = 1;
pub const R_X86_64_PC32: u32 = 2;
pub const R_X86_64_GOT32: u32 = 3;
pub const R_X86_64_PLT32: u32 = 4; // 用于函数调用 (PIE 兼容)
pub const R_X86_64_COPY: u32 = 5;
pub const R_X86_64_GLOB_DAT: u32 = 6; // GOT 数据（动态库符号）
pub const R_X86_64_JUMP_SLOT: u32 = 7; // PLT 槽
pub const R_X86_64_RELATIVE: u32 = 8; // base + offset
pub const R_X86_64_GOTPCREL: u32 = 9;
pub const R_X86_64_32: u32 = 10;
pub const R_X86_64_32S: u32 = 11;
pub const R_X86_64_16: u32 = 12;
pub const R_X86_64_PC16: u32 = 13;
pub const R_X86_64_8: u32 = 14;
pub const R_X86_64_PC8: u32 = 15;
pub const R_X86_64_TPOFF: u32 = 17; // TLS: traditional thread-pointer offset (non-standard alias)
pub const R_X86_64_TPOFF64: u32 = 18; // TLS: thread pointer offset (64-bit)
pub const R_X86_64_TLSGD: u32 = 19; // TLS General Dynamic
pub const R_X86_64_TLSLD: u32 = 20; // TLS Local Dynamic
pub const R_X86_64_DTPOFF32: u32 = 21; // TLS: DTP offset (32-bit)
pub const R_X86_64_GOTTPOFF: u32 = 22; // TLS: IE PC-relative to GOT TPOFF entry
pub const R_X86_64_TPOFF32: u32 = 23; // TLS: thread pointer offset (32-bit, sign-extend)
pub const R_X86_64_PC64: u32 = 24; // PC-relative 64-bit
pub const R_X86_64_GOTOFF64: u32 = 25; // 64-bit GOT-relative
pub const R_X86_64_GOTPC32: u32 = 26; // 32-bit PC-relative to GOT
pub const R_X86_64_GOT64: u32 = 27; // 64-bit GOT entry
pub const R_X86_64_GOTPCREL64: u32 = 28; // 64-bit GOT-relative
pub const R_X86_64_GOTPC64: u32 = 29; // 64-bit PC-relative to GOT
pub const R_X86_64_GOTPLT64: u32 = 30; // 64-bit GOT/PLT entry
pub const R_X86_64_PLTOFF64: u32 = 31; // 64-bit PC-relative to PLT
pub const R_X86_64_SIZE32: u32 = 32; // 32-bit symbol size
pub const R_X86_64_SIZE64: u32 = 33; // 64-bit symbol size
pub const R_X86_64_GOTPC32_TLSDESC: u32 = 34; // TLSDESC GOT PC-relative 32
pub const R_X86_64_DTPMOD64: u32 = 35; // TLS: module ID
pub const R_X86_64_DTPOFF64: u32 = 36; // TLS: dynamic thread pointer offset (64-bit)
pub const R_X86_64_IRELATIVE: u32 = 37; // IFUNC resolver

// i386 (EM_386) 重定位类型 —— `-m16` 对象的 REL 节使用（psABI）。
pub const R_386_NONE: u32 = 0;
pub const R_386_32: u32 = 1; // 32 位绝对地址（全局、函数指针、字符串）
pub const R_386_PC32: u32 = 2; // call/jmp rel32（字段写 -4）
pub const R_386_16: u32 = 20; // 16 位绝对地址（lcallw 的 disp16、code16 的绝对寻址）
pub const R_386_PC16: u32 = 21;
pub const R_386_8: u32 = 22;
pub const R_386_PC8: u32 = 23;

// AArch64 重定位类型
pub const R_AARCH64_ABS64: u32 = 257;
pub const R_AARCH64_ABS32: u32 = 258;
pub const R_AARCH64_ABS16: u32 = 259;
pub const R_AARCH64_PREL64: u32 = 260;
pub const R_AARCH64_PREL32: u32 = 261;
pub const R_AARCH64_PREL16: u32 = 262;
pub const R_AARCH64_ADR_PREL_LO21: u32 = 274;
pub const R_AARCH64_ADR_PREL_PG_HI21: u32 = 275;
pub const R_AARCH64_ADR_PREL_PG_HI21_NC: u32 = 276;
pub const R_AARCH64_ADD_ABS_LO12_NC: u32 = 277;
pub const R_AARCH64_LDST8_ABS_LO12_NC: u32 = 278;
pub const R_AARCH64_LDST16_ABS_LO12_NC: u32 = 284;
pub const R_AARCH64_LDST32_ABS_LO12_NC: u32 = 285;
pub const R_AARCH64_LDST64_ABS_LO12_NC: u32 = 286;
pub const R_AARCH64_LDST128_ABS_LO12_NC: u32 = 299;
pub const R_AARCH64_CALL26: u32 = 283;
pub const R_AARCH64_JUMP26: u32 = 282;
pub const R_AARCH64_MOVW_UABS_G0: u32 = 287;
pub const R_AARCH64_MOVW_UABS_G1: u32 = 288;
pub const R_AARCH64_MOVW_UABS_G2: u32 = 289;
pub const R_AARCH64_MOVW_UABS_G3: u32 = 290;
pub const R_AARCH64_MOVW_SABS_G0: u32 = 291;
pub const R_AARCH64_MOVW_SABS_G1: u32 = 292;
pub const R_AARCH64_MOVW_SABS_G2: u32 = 293;
pub const R_AARCH64_GOTREL64: u32 = 311;
pub const R_AARCH64_GOT_LD_PREL19: u32 = 309;
// AArch64 TLS 重定位
pub const R_AARCH64_TLSGD_ADR_PREL21: u32 = 512;
pub const R_AARCH64_TLSGD_ADR_PAGE21: u32 = 513;
pub const R_AARCH64_TLSGD_ADD_LO12_NC: u32 = 514;
pub const R_AARCH64_TLSGD_MOVW_G1: u32 = 516;
pub const R_AARCH64_TLSGD_MOVW_G0_NC: u32 = 517;
pub const R_AARCH64_TLSLD_ADR_PREL21: u32 = 518;
pub const R_AARCH64_TLSLD_ADR_PAGE21: u32 = 519;
pub const R_AARCH64_TLSLD_ADD_LO12_NC: u32 = 520;
pub const R_AARCH64_TLSLD_MOVW_G1: u32 = 522;
pub const R_AARCH64_TLSLD_MOVW_G0_NC: u32 = 523;
pub const R_AARCH64_TLSIE_MOVW_GOTTPREL_G1: u32 = 540;
pub const R_AARCH64_TLSIE_MOVW_GOTTPREL_G0_NC: u32 = 541;
pub const R_AARCH64_TLSIE_ADR_GOTTPREL_PAGE21: u32 = 542;
pub const R_AARCH64_TLSIE_LD64_GOTTPREL_LO12_NC: u32 = 543;
pub const R_AARCH64_TLSIE_LD_GOTTPREL_PREL19: u32 = 544;
pub const R_AARCH64_TLSLE_MOVW_TPREL_G2: u32 = 545;
pub const R_AARCH64_TLSLE_MOVW_TPREL_G1: u32 = 546;
pub const R_AARCH64_TLSLE_MOVW_TPREL_G1_NC: u32 = 547;
pub const R_AARCH64_TLSLE_MOVW_TPREL_G0: u32 = 548;
pub const R_AARCH64_TLSLE_MOVW_TPREL_G0_NC: u32 = 549;
pub const R_AARCH64_TLSLE_ADD_TPREL_HI12: u32 = 550;
pub const R_AARCH64_TLSLE_ADD_TPREL_LO12: u32 = 551;
pub const R_AARCH64_TLSLE_ADD_TPREL_LO12_NC: u32 = 552;
pub const R_AARCH64_TLSDESC_LD_PREL19: u32 = 560;
pub const R_AARCH64_TLSDESC_ADR_PREL21: u32 = 561;
pub const R_AARCH64_TLSDESC_ADR_PAGE21: u32 = 562;
pub const R_AARCH64_TLSDESC_LD64_LO12: u32 = 563;
pub const R_AARCH64_TLSDESC_ADD_LO12: u32 = 564;
pub const R_AARCH64_TLSDESC_OFF_G1: u32 = 565;
pub const R_AARCH64_TLSDESC_OFF_G0_NC: u32 = 566;
pub const R_AARCH64_TLSDESC_LDR: u32 = 567;
pub const R_AARCH64_TLSDESC_ADD: u32 = 568;
pub const R_AARCH64_TLSDESC_CALL: u32 = 569;
pub const R_AARCH64_TPREL64: u32 = 1030;
pub const R_AARCH64_DTPREL64: u32 = 1031;

// RISC-V 重定位类型
//
// ⚠️ 这张表曾经整段照抄 x86_64 的编号（JAL=5、PCREL_HI20=20…），后果是
// `jal` 被读成 JUMP_SLOT、PCREL_HI20 变 GOT_HI20、LO12 变 TLS_GOT_HI20，
// 链接器直接断言 "accessed both as normal and thread local symbol"。
// 真值一律以 binutils `elf.h` 的 `R_RISCV_*` 为准 —— 与 x86_64/aarch64 的
// 编号**没有任何关系**，不许再"对齐"。
pub const R_RISCV_NONE: u32 = 0;
pub const R_RISCV_32: u32 = 1;
pub const R_RISCV_64: u32 = 2;
pub const R_RISCV_RELATIVE: u32 = 3;
pub const R_RISCV_COPY: u32 = 4;
pub const R_RISCV_JUMP_SLOT: u32 = 5;
pub const R_RISCV_TLS_DTPMOD32: u32 = 6;
pub const R_RISCV_TLS_DTPMOD64: u32 = 7;
pub const R_RISCV_TLS_DTPREL32: u32 = 8;
pub const R_RISCV_TLS_DTPREL64: u32 = 9;
pub const R_RISCV_TLS_TPREL32: u32 = 10;
pub const R_RISCV_TLS_TPREL64: u32 = 11;
pub const R_RISCV_TLSDESC: u32 = 12;
pub const R_RISCV_BRANCH: u32 = 16;
pub const R_RISCV_JAL: u32 = 17;
pub const R_RISCV_CALL: u32 = 18;
pub const R_RISCV_CALL_PLT: u32 = 19;
pub const R_RISCV_GOT_HI20: u32 = 20;
pub const R_RISCV_TLS_GOT_HI20: u32 = 21;
pub const R_RISCV_TLS_GD_HI20: u32 = 22;
pub const R_RISCV_PCREL_HI20: u32 = 23;
pub const R_RISCV_PCREL_LO12_I: u32 = 24;
pub const R_RISCV_PCREL_LO12_S: u32 = 25;
pub const R_RISCV_HI20: u32 = 26;
pub const R_RISCV_LO12_I: u32 = 27;
pub const R_RISCV_LO12_S: u32 = 28;
pub const R_RISCV_TPREL_HI20: u32 = 29;
pub const R_RISCV_TPREL_LO12_I: u32 = 30;
pub const R_RISCV_TPREL_LO12_S: u32 = 31;
pub const R_RISCV_TPREL_ADD: u32 = 32;
pub const R_RISCV_ADD8: u32 = 33;
pub const R_RISCV_ADD16: u32 = 34;
pub const R_RISCV_ADD32: u32 = 35;
pub const R_RISCV_ADD64: u32 = 36;
pub const R_RISCV_SUB8: u32 = 37;
pub const R_RISCV_SUB16: u32 = 38;
pub const R_RISCV_SUB32: u32 = 39;
pub const R_RISCV_SUB64: u32 = 40;
pub const R_RISCV_ALIGN: u32 = 43;
pub const R_RISCV_RVC_BRANCH: u32 = 44;
pub const R_RISCV_RVC_JUMP: u32 = 45;
pub const R_RISCV_GPREL_I: u32 = 47;
pub const R_RISCV_GPREL_S: u32 = 48;
pub const R_RISCV_RELAX: u32 = 51;
pub const R_RISCV_SUB6: u32 = 52;
pub const R_RISCV_SET6: u32 = 53;
pub const R_RISCV_SET8: u32 = 54;
pub const R_RISCV_SET16: u32 = 55;
pub const R_RISCV_SET32: u32 = 56;
pub const R_RISCV_32_PCREL: u32 = 57;
pub const R_RISCV_PLT32: u32 = 59;
pub const R_RISCV_SET_ULEB128: u32 = 60;
pub const R_RISCV_SUB_ULEB128: u32 = 61;
pub const R_RISCV_TLSDESC_HI20: u32 = 62;
pub const R_RISCV_TLSDESC_LOAD_LO12: u32 = 63;
pub const R_RISCV_TLSDESC_ADD_LO12: u32 = 64;
pub const R_RISCV_TLSDESC_CALL: u32 = 65;
// 别名：旧代码/内核里的两种写法，语义都是"TLS 相对偏移（静态链接形态）"。
pub const R_RISCV_TPREL64: u32 = R_RISCV_TLS_TPREL64;
pub const R_RISCV_TPOFF64: u32 = R_RISCV_TLS_TPREL64;
pub const R_RISCV_TLS_GD_LO12_I: u32 = R_RISCV_TLSDESC_ADD_LO12;

// MIPS 重定位类型
pub const R_MIPS_NONE: u32 = 0;
pub const R_MIPS_16: u32 = 1;
pub const R_MIPS_32: u32 = 2;
pub const R_MIPS_REL32: u32 = 3;
pub const R_MIPS_26: u32 = 4;
pub const R_MIPS_HI16: u32 = 5;
pub const R_MIPS_LO16: u32 = 6;
pub const R_MIPS_GPREL16: u32 = 7;
pub const R_MIPS_LITERAL: u32 = 8;
pub const R_MIPS_GOT16: u32 = 9;
pub const R_MIPS_PC16: u32 = 10;
pub const R_MIPS_CALL16: u32 = 11;
pub const R_MIPS_GPREL32: u32 = 12;
pub const R_MIPS_GOT_HI16: u32 = 20;
pub const R_MIPS_GOT_LO16: u32 = 21;
pub const R_MIPS_TLS_GD: u32 = 22;
pub const R_MIPS_TLS_LDM: u32 = 23;
pub const R_MIPS_TLS_DTPREL_HI16: u32 = 25;
pub const R_MIPS_TLS_DTPREL_LO16: u32 = 26;
pub const R_MIPS_TLS_GOTTPREL: u32 = 27;
pub const R_MIPS_64: u32 = 18;
pub const R_MIPS_HIGHER: u32 = 28;
pub const R_MIPS_HIGHEST: u32 = 29;
pub const R_MIPS_CALL_HI16: u32 = 30;
pub const R_MIPS_CALL_LO16: u32 = 31;
pub const R_MIPS_SUB: u32 = 36;
pub const R_MIPS_INSERT_H: u32 = 37;
pub const R_MIPS_INSERT_L: u32 = 38;

// ARM 重定位类型
pub const R_ARM_NONE: u32 = 0;
pub const R_ARM_ABS32: u32 = 2;
pub const R_ARM_ABS16: u32 = 5;
pub const R_ARM_ABS8: u32 = 6;
pub const R_ARM_PREL32: u32 = 42;
pub const R_ARM_CALL: u32 = 28;
pub const R_ARM_JUMP24: u32 = 29;
pub const R_ARM_PC24: u32 = 1; // deprecated alias for CALL
pub const R_ARM_THM_CALL: u32 = 102;
pub const R_ARM_THM_JUMP24: u32 = 30;
pub const R_ARM_THM_JUMP19: u32 = 51;
pub const R_ARM_MOVW_ABS_NC: u32 = 43;
pub const R_ARM_MOVT_ABS: u32 = 44;
pub const R_ARM_MOVW_PREL_NC: u32 = 45;
pub const R_ARM_MOVT_PREL: u32 = 46;
pub const R_ARM_THM_MOVW_ABS_NC: u32 = 47;
pub const R_ARM_THM_MOVT_ABS: u32 = 48;
pub const R_ARM_THM_MOVW_PREL_NC: u32 = 49;
pub const R_ARM_THM_MOVT_PREL: u32 = 50;

// 符号类型 (扩展, 用于 STT_GNU_IFUNC)
pub const STT_GNU_IFUNC: u8 = 10;

// 数据结构

/// 符号表条目 (供 .o 使用)
#[derive(Clone, Debug)]
pub struct ElfSym {
    pub name: String,
    pub section: u16, // 节索引 (0=SHN_UNDEF)
    pub value: u64,   // 节内偏移
    pub size: u64,
    pub bind: u8,       // STB_LOCAL / STB_GLOBAL / STB_WEAK
    pub ty: u8,         // STT_NOTYPE / STT_FUNC / STT_OBJECT
    pub visibility: u8, // STV_DEFAULT / STV_HIDDEN / STV_PROTECTED
}

/// 重定位条目 (供 .rela.text 使用)
#[derive(Clone, Debug)]
pub struct ElfRela {
    pub offset: u64,    // .text 内修补位置
    pub sym_index: u32, // .symtab 中的符号索引
    pub rel_type: u32,  // R_X86_64_PC32 等
    pub addend: i64,
}

/// 可写数据载荷（`.data` / `.bss` / `.rela.data`）。
///
/// 为什么单独成结构体而不是给 `build_elf_rel_generic` 再加五个参数：
/// aarch64 / mips64 都还没做数据节，调用点传 [`ElfRwData::EMPTY`] 即可，
/// 节号布局与改动前**逐字节相同**（`present()` 为假时整条链路不分叉）。
#[derive(Clone, Copy)]
pub struct ElfRwData<'a> {
    /// `.data` 内容（SHF_ALLOC | SHF_WRITE）
    pub data: &'a [u8],
    /// `.bss` 字节数（SHT_NOBITS，不占文件空间）
    pub bss_size: u64,
    pub data_align: u64,
    pub bss_align: u64,
    /// `.rela.data` 条目（`data` 里那些"存的是符号地址"的槽位）
    pub relocations: &'a [ElfRela],
}

impl<'a> ElfRwData<'a> {
    pub const EMPTY: ElfRwData<'static> = ElfRwData {
        data: &[],
        bss_size: 0,
        data_align: 8,
        bss_align: 8,
        relocations: &[],
    };

    /// 是否需要发 `.data` / `.bss`（`.rela.data` 只随两者一起出现）
    pub fn present(&self) -> bool {
        !self.data.is_empty() || self.bss_size > 0
    }
}

/// 自定义 ELF 节 (用于 section 属性)
#[derive(Clone, Debug)]
pub struct ElfSection {
    pub name: String,
    pub data: Vec<u8>,
    pub ty: u32,    // SHT_PROGBITS / SHT_NOBITS
    pub flags: u32, // SHF_ALLOC | SHF_WRITE | SHF_EXECINSTR
    pub align: u64,
    /// COMDAT group signature name (e.g., mangled function name).
    /// When set, SHF_GROUP flag is added to this section's flags.
    pub group_name: Option<String>,
}

/// COMDAT group: groups multiple sections under a signature symbol.
/// The linker keeps only one copy of groups with the same signature.
#[derive(Clone, Debug)]
pub struct ComdatGroup {
    /// Signature symbol name (typically the mangled function/variable name)
    pub signature: String,
    /// Indices of member sections in the output section header table.
    /// These indices refer to the final section indices after all sections
    /// (including SHT_GROUP) are laid out.
    pub member_sec_indices: Vec<u32>,
}

/// 额外 .rela 节 (用于 .init_array 等自定义节的重定位)
#[derive(Clone, Debug)]
pub struct ExtraRelaSection {
    pub name: String, // e.g. ".rela.init_array"
    pub relocations: Vec<ElfRela>,
    pub target_sec_index: u32, // sh_info: 目标节索引
}

// ET_EXEC 构建 (现有逻辑)

pub fn build_elf_x86_64(code: &[u8], entry: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(code.len() + 256);
    // ELF Header (64 bytes)
    out.extend_from_slice(&ELFMAG);
    out.push(ELFCLASS64);
    out.push(ELFDATA2LSB);
    out.push(EV_CURRENT);
    out.push(0); // ei_osabi
    out.extend_from_slice(&[0u8; 8]); // ei_pad
    out.extend_from_slice(&ET_EXEC.to_le_bytes());
    out.extend_from_slice(&EM_X86_64.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes()); // e_version
    out.extend_from_slice(&entry.to_le_bytes());
    out.extend_from_slice(&64u64.to_le_bytes()); // e_phoff
    out.extend_from_slice(&0u64.to_le_bytes()); // e_shoff
    out.extend_from_slice(&0u32.to_le_bytes()); // e_flags
    out.extend_from_slice(&64u16.to_le_bytes()); // e_ehsize
    out.extend_from_slice(&56u16.to_le_bytes()); // e_phentsize
    out.extend_from_slice(&1u16.to_le_bytes()); // e_phnum
    out.extend_from_slice(&0u16.to_le_bytes()); // e_shentsize
    out.extend_from_slice(&0u16.to_le_bytes()); // e_shnum
    out.extend_from_slice(&0u16.to_le_bytes()); // e_shstrndx

    // Program Header
    let p_vaddr = 0x400000u64;
    let p_filesz = (64 + 56) as u64 + code.len() as u64;
    out.extend_from_slice(&PT_LOAD.to_le_bytes());
    out.extend_from_slice(&7u32.to_le_bytes()); // p_flags (PF_R|PF_W|PF_X)
    out.extend_from_slice(&0u64.to_le_bytes()); // p_offset
    out.extend_from_slice(&p_vaddr.to_le_bytes());
    out.extend_from_slice(&p_vaddr.to_le_bytes()); // p_paddr
    out.extend_from_slice(&p_filesz.to_le_bytes());
    out.extend_from_slice(&p_filesz.to_le_bytes()); // p_memsz
    out.extend_from_slice(&0x1000u64.to_le_bytes());

    // Code
    out.extend_from_slice(code);
    out
}

/// ET_EXEC + 节头表 / 符号表（供 readelf -s 等工具使用）
pub fn build_elf_exec_x86_64(
    image: &[u8],
    entry: u64,
    text_size: u64,
    rodata_size: u64,
    tdata_size: u64,
    tbss_size: u64,
    data_size: u64,
    bss_size: u64,
    symbols: &[ElfSym],
) -> Vec<u8> {
    let hdr = 64 + 56;
    let p_vaddr = 0x400000u64;

    let mut shstr = vec![0u8];
    let mut names: Vec<&str> = vec![".text"];
    if rodata_size > 0 {
        names.push(".rodata");
    }
    if tdata_size > 0 {
        names.push(".tdata");
    }
    if tbss_size > 0 {
        names.push(".tbss");
    }
    if data_size > 0 {
        names.push(".data");
    }
    if bss_size > 0 {
        names.push(".bss");
    }
    names.extend_from_slice(&[".symtab", ".strtab", ".shstrtab"]);
    let mut name_off = vec![0u32];
    for n in &names {
        name_off.push(shstr.len() as u32);
        shstr.extend_from_slice(n.as_bytes());
        shstr.push(0);
    }

    let (strtab, sym_name_offsets) = build_strtab(symbols);
    let symtab_data = build_symtab(symbols, &sym_name_offsets);
    let n_locals = symbols.iter().filter(|s| s.bind == STB_LOCAL).count() as u32;

    let sh_symtab = {
        let mut idx = 2u16;
        if rodata_size > 0 {
            idx += 1;
        }
        if tdata_size > 0 {
            idx += 1;
        }
        if tbss_size > 0 {
            idx += 1;
        }
        if data_size > 0 {
            idx += 1;
        }
        if bss_size > 0 {
            idx += 1;
        }
        idx
    };
    let sh_strtab = sh_symtab + 1;
    let sh_shstrtab = sh_strtab + 1;
    let shnum = sh_shstrtab + 1;

    let mut out = vec![0u8; hdr];
    // 占位 ELF 头 + Program Header

    let image_off = hdr as u64;
    out.extend_from_slice(image);

    let symtab_off = out.len() as u64;
    out.extend_from_slice(&symtab_data);
    let strtab_off = out.len() as u64;
    out.extend_from_slice(&strtab);
    let shstrtab_off = out.len() as u64;
    out.extend_from_slice(&shstr);

    let shoff = align(out.len() as u64, 8);
    pad_to(&mut out, shoff as usize);
    write_sh_null(&mut out);

    let mut vaddr = p_vaddr + hdr as u64;
    let mut file_off = image_off;
    write_section_header(
        &mut out,
        name_off[1],
        SHT_PROGBITS,
        SHF_ALLOC | SHF_EXECINSTR,
        vaddr,
        file_off,
        text_size,
        0,
        0,
        16,
        0,
        false,
    );
    vaddr += text_size;
    file_off += text_size;

    let mut ni = 2usize;
    if rodata_size > 0 {
        write_section_header(
            &mut out,
            name_off[ni],
            SHT_PROGBITS,
            SHF_ALLOC,
            vaddr,
            file_off,
            rodata_size,
            0,
            0,
            8,
            0,
            false,
        );
        vaddr += rodata_size;
        file_off += rodata_size;
        ni += 1;
    }
    if tdata_size > 0 {
        write_section_header(
            &mut out,
            name_off[ni],
            SHT_PROGBITS,
            SHF_ALLOC | SHF_WRITE | SHF_TLS,
            vaddr,
            file_off,
            tdata_size,
            0,
            0,
            8,
            0,
            false,
        );
        vaddr += tdata_size;
        // file_off 在每个分支各自更新后已隐式累加；此处避免 dead-store 警告。
        ni += 1;
    }
    if tbss_size > 0 {
        write_section_header(
            &mut out,
            name_off[ni],
            SHT_NOBITS,
            SHF_ALLOC | SHF_WRITE | SHF_TLS,
            vaddr,
            0,
            tbss_size,
            0,
            0,
            8,
            0,
            false,
        );
        ni += 1;
    }
    if data_size > 0 {
        write_section_header(
            &mut out,
            name_off[ni],
            SHT_PROGBITS,
            SHF_ALLOC | SHF_WRITE,
            vaddr,
            file_off,
            data_size,
            0,
            0,
            8,
            0,
            false,
        );
        // vaddr and file_off updated but not used in subsequent writes
        ni += 1;
    }
    if bss_size > 0 {
        write_section_header(
            &mut out,
            name_off[ni],
            SHT_NOBITS,
            SHF_ALLOC | SHF_WRITE,
            vaddr,
            0,
            bss_size,
            0,
            0,
            8,
            0,
            false,
        );
        // bss size updated for section header
        ni += 1;
    }

    write_section_header(
        &mut out,
        name_off[ni],
        SHT_SYMTAB,
        0,
        0,
        symtab_off,
        symtab_data.len() as u64,
        sh_strtab as u32,
        n_locals,
        8,
        24,
        false,
    );
    ni += 1;
    write_section_header(
        &mut out,
        name_off[ni],
        SHT_STRTAB,
        0,
        0,
        strtab_off,
        strtab.len() as u64,
        0,
        0,
        1,
        0,
        false,
    );
    ni += 1;
    write_section_header(
        &mut out,
        name_off[ni],
        SHT_STRTAB,
        0,
        0,
        shstrtab_off,
        shstr.len() as u64,
        0,
        0,
        1,
        0,
        false,
    );

    // 回填 ELF 头与 Program Header
    out[0..4].copy_from_slice(&ELFMAG);
    out[4] = ELFCLASS64;
    out[5] = ELFDATA2LSB;
    out[6] = EV_CURRENT;
    out[0x10..0x12].copy_from_slice(&ET_EXEC.to_le_bytes());
    out[0x12..0x14].copy_from_slice(&EM_X86_64.to_le_bytes());
    out[0x14..0x18].copy_from_slice(&1u32.to_le_bytes());
    out[0x18..0x20].copy_from_slice(&entry.to_le_bytes());
    out[0x20..0x28].copy_from_slice(&64u64.to_le_bytes()); // e_phoff
    out[0x28..0x30].copy_from_slice(&shoff.to_le_bytes());
    out[0x34..0x36].copy_from_slice(&64u16.to_le_bytes());
    out[0x36..0x38].copy_from_slice(&56u16.to_le_bytes());
    out[0x38..0x3a].copy_from_slice(&1u16.to_le_bytes());
    out[0x3a..0x3c].copy_from_slice(&64u16.to_le_bytes());
    out[0x3c..0x3e].copy_from_slice(&shnum.to_le_bytes());
    out[0x3e..0x40].copy_from_slice(&sh_shstrtab.to_le_bytes());

    let p_filesz = hdr as u64 + image.len() as u64;
    let p_memsz = p_filesz + tbss_size + bss_size;
    out[0x40..0x44].copy_from_slice(&PT_LOAD.to_le_bytes());
    out[0x44..0x48].copy_from_slice(&7u32.to_le_bytes());
    out[0x48..0x50].copy_from_slice(&0u64.to_le_bytes());
    out[0x50..0x58].copy_from_slice(&p_vaddr.to_le_bytes());
    out[0x58..0x60].copy_from_slice(&p_vaddr.to_le_bytes());
    out[0x60..0x68].copy_from_slice(&p_filesz.to_le_bytes());
    out[0x68..0x70].copy_from_slice(&p_memsz.to_le_bytes());
    out[0x70..0x78].copy_from_slice(&0x1000u64.to_le_bytes());

    out
}

/// AArch64 ET_EXEC（静态可执行，.text + 可选 .rodata 同段）
pub fn build_elf_aarch64(code: &[u8], rodata: &[u8], entry: u64) -> Vec<u8> {
    let rodata_off = align_up(code.len(), 8);
    let mut combined = Vec::with_capacity(rodata_off + rodata.len());
    combined.extend_from_slice(code);
    pad_to(&mut combined, rodata_off);
    combined.extend_from_slice(rodata);
    let code = &combined;
    let mut out = Vec::with_capacity(code.len() + 256);
    out.extend_from_slice(&ELFMAG);
    out.push(ELFCLASS64);
    out.push(ELFDATA2LSB);
    out.push(EV_CURRENT);
    out.push(0);
    out.extend_from_slice(&[0u8; 8]);
    out.extend_from_slice(&ET_EXEC.to_le_bytes());
    out.extend_from_slice(&EM_AARCH64.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&entry.to_le_bytes());
    out.extend_from_slice(&64u64.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&64u16.to_le_bytes());
    out.extend_from_slice(&56u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());

    let p_vaddr = 0x400000u64;
    let p_filesz = (64 + 56) as u64 + code.len() as u64;
    out.extend_from_slice(&PT_LOAD.to_le_bytes());
    out.extend_from_slice(&7u32.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&p_vaddr.to_le_bytes());
    out.extend_from_slice(&p_vaddr.to_le_bytes());
    out.extend_from_slice(&p_filesz.to_le_bytes());
    out.extend_from_slice(&p_filesz.to_le_bytes());
    out.extend_from_slice(&0x1000u64.to_le_bytes());
    out.extend_from_slice(code);
    out
}

/// AArch64 ET_REL .o（.text + 可选 .rodata + symtab + rela）
pub fn build_elf_rel_aarch64(
    text: &[u8],
    rodata: &[u8],
    symbols: &[ElfSym],
    relocations: &[ElfRela],
    rodata_relocations: &[ElfRela],
    extra_sections: &[ElfSection],
    comdat_groups: &[ComdatGroup],
) -> Vec<u8> {
    build_elf_rel_generic(
        EM_AARCH64,
        text,
        rodata,
        &ElfRwData::EMPTY,
        symbols,
        relocations,
        rodata_relocations,
        extra_sections,
        comdat_groups,
        ELFDATA2LSB,
    )
}

/// RISC-V ET_EXEC
pub fn build_elf_riscv64(code: &[u8], rodata: &[u8], entry: u64) -> Vec<u8> {
    let rodata_off = align_up(code.len(), 8);
    let mut combined = Vec::with_capacity(rodata_off + rodata.len());
    combined.extend_from_slice(code);
    pad_to(&mut combined, rodata_off);
    combined.extend_from_slice(rodata);
    let code = &combined;
    let mut out = Vec::with_capacity(code.len() + 256);
    out.extend_from_slice(&ELFMAG);
    out.push(ELFCLASS64);
    out.push(ELFDATA2LSB);
    out.push(EV_CURRENT);
    out.push(0);
    out.extend_from_slice(&[0u8; 8]);
    out.extend_from_slice(&ET_EXEC.to_le_bytes());
    out.extend_from_slice(&EM_RISCV.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&entry.to_le_bytes());
    out.extend_from_slice(&64u64.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&64u16.to_le_bytes());
    out.extend_from_slice(&56u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());

    let p_vaddr = 0x400000u64;
    let p_filesz = (64 + 56) as u64 + code.len() as u64;
    out.extend_from_slice(&PT_LOAD.to_le_bytes());
    out.extend_from_slice(&7u32.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&p_vaddr.to_le_bytes());
    out.extend_from_slice(&p_vaddr.to_le_bytes());
    out.extend_from_slice(&p_filesz.to_le_bytes());
    out.extend_from_slice(&p_filesz.to_le_bytes());
    out.extend_from_slice(&0x1000u64.to_le_bytes());
    out.extend_from_slice(code);
    out
}

/// RISC-V ET_REL .o
pub fn build_elf_rel_riscv64(
    text: &[u8],
    rodata: &[u8],
    symbols: &[ElfSym],
    relocations: &[ElfRela],
    rodata_relocations: &[ElfRela],
    extra_sections: &[ElfSection],
    comdat_groups: &[ComdatGroup],
) -> Vec<u8> {
    build_elf_rel_generic(
        EM_RISCV,
        text,
        rodata,
        &ElfRwData::EMPTY,
        symbols,
        relocations,
        rodata_relocations,
        extra_sections,
        comdat_groups,
        ELFDATA2LSB,
    )
}

/// RISC-V ET_REL .o（带 `.data` / `.bss` / `.rela.data`）。
///
/// 与 [`build_elf_rel_riscv64`] 的唯一区别是可写数据节；`rw.present()` 为真时
/// 节号固定为 `.text`=1 / `.rodata`=2 / `.data`=3 / `.bss`=4，后端按这三个常量
/// 填 `st_shndx`（见 `codegen/riscv64/codegen/struct_def.rs` 的 `SEC_*`）。
pub fn build_elf_rel_riscv64_rw(
    text: &[u8],
    rodata: &[u8],
    rw: &ElfRwData<'_>,
    symbols: &[ElfSym],
    relocations: &[ElfRela],
    rodata_relocations: &[ElfRela],
    extra_sections: &[ElfSection],
    comdat_groups: &[ComdatGroup],
) -> Vec<u8> {
    build_elf_rel_generic(
        EM_RISCV,
        text,
        rodata,
        rw,
        symbols,
        relocations,
        rodata_relocations,
        extra_sections,
        comdat_groups,
        ELFDATA2LSB,
    )
}

/// 通用 ET_REL 构建（AArch64 / RISC-V / MIPS64）
fn build_elf_rel_generic(
    e_machine: u16,
    text: &[u8],
    rodata: &[u8],
    rw: &ElfRwData<'_>,
    symbols: &[ElfSym],
    relocations: &[ElfRela],
    rodata_relocations: &[ElfRela],
    extra_sections: &[ElfSection],
    comdat_groups: &[ComdatGroup],
    ei_data: u8,
) -> Vec<u8> {
    // 为什么必须在这里做端序判定: 本函数是 x86_64/aarch64/riscv64/mips64 共用的 ET_REL
    // 生产者, 而 mips64 (target.rs: Arch::Mips64 => Endian::Big) 传入 ELFDATA2MSB。
    // 此前 ei_data 只被写进 e_ident、正文一律 to_le_bytes(), 等于"文件自称大端、
    // 正文全是小端": binutils 按大端回读得到 e_type=0x100 / e_machine=0x800 /
    // e_shoff=5.7e17, 于是 `objdump -h` 直接 "file format not recognized"。
    // 判据只有一条: 正文必须与文件自己声明的 EI_DATA 一致。
    // 范式照搬同文件 ELF32 写者 build_elf32_rel_generic (mips32/arm 早已如此)。
    let is_be = ei_data == ELFDATA2MSB;
    let ew_u16 = |v: u16| -> [u8; 2] {
        if is_be {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        }
    };
    let ew_u32 = |v: u32| -> [u8; 4] {
        if is_be {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        }
    };
    let ew_u64 = |v: u64| -> [u8; 8] {
        if is_be {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        }
    };
    let ew_i64 = |v: i64| -> [u8; 8] {
        if is_be {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        }
    };
    let mut shstr = vec![0u8];
    let mut strtab = vec![0u8];
    let sec_name_off = |buf: &mut Vec<u8>, name: &str| -> u32 {
        let off = buf.len() as u32;
        buf.extend_from_slice(name.as_bytes());
        buf.push(0);
        off
    };
    let has_rw = rw.present();
    // `.data`/`.bss` 在场时 `.rodata` 一律发（哪怕是空节）: 后端把
    // `.text`=1/.rodata=2/.data=3/.bss=4 当常量填 `st_shndx`，空 rodata 若被省掉，
    // 后面所有节号整体前移一格，符号就会指向隔壁节。
    let emit_rodata = !rodata.is_empty() || has_rw;
    let text_name = sec_name_off(&mut shstr, ".text");
    let rodata_name = if emit_rodata {
        sec_name_off(&mut shstr, ".rodata")
    } else {
        0
    };
    let data_name = if has_rw { sec_name_off(&mut shstr, ".data") } else { 0 };
    let bss_name = if has_rw { sec_name_off(&mut shstr, ".bss") } else { 0 };
    let rela_data_name = if rw.relocations.is_empty() {
        0
    } else {
        sec_name_off(&mut shstr, ".rela.data")
    };
    let symtab_name = sec_name_off(&mut shstr, ".symtab");
    let strtab_name = sec_name_off(&mut shstr, ".strtab");
    let shstrtab_name = sec_name_off(&mut shstr, ".shstrtab");
    let rela_text_name = sec_name_off(&mut shstr, ".rela.text");
    let rela_rodata_name = if rodata_relocations.is_empty() {
        0
    } else {
        sec_name_off(&mut shstr, ".rela.rodata")
    };
    let extra_names: Vec<u32> = extra_sections
        .iter()
        .map(|s| sec_name_off(&mut shstr, &s.name))
        .collect();
    // COMDAT group section names (.group.<signature>)
    let comdat_names: Vec<u32> = comdat_groups
        .iter()
        .map(|g| sec_name_off(&mut shstr, &format!(".group.{}", g.signature)))
        .collect();
    // `.note.GNU-stack`：与 x86_64 写者 `build_elf_rel_x86_64` 同一条规则（GAS 对每个 C
    // 文件都补，缺节会被 `ld` 判成「implied executable stack」并刷警告）。本表的节号是
    // 现算的，但仍一律**追加**在最后一条，与 x86_64 侧的坐标口径保持一致。
    let note_stack_name = sec_name_off(&mut shstr, ".note.GNU-stack");

    // .symtab: 三条 gABI 硬约束 (一次性补齐)
    // (A) 条目尺寸: Elf64_Sym 恒为 24 字节, 与端序无关。
    // (B) 位域布局: st_info = (STB_* << 4) | STT_*, st_other = STV_*。
    // (C) 排布: 所有 STB_LOCAL 必须整体排在首个 GLOBAL/WEAK 之前, 且节头
    //     sh_info = 首个非局部符号的下标 (= 局部符号数, 含下标 0 的空符号)。
    //
    // 为什么 (B)(C) 与 (A) 必须一起修: 三者是同一张表的互补判据。只修 (A) 的话,
    // readelf 会把每个符号都读成 STB_LOCAL (旧代码把 ty 直接写进 st_info, bind 一个
    // 比特都没放进去), 于是"下标 >= sh_info 的局部符号"必然成立, `local symbol N found
    // at index >= .symtab's sh_info value` 警告依旧存在; 而只修 (B) 不修 (C) 时,
    // 含 static 函数的 TU 会把 LOCAL 排在 GLOBAL 之后, 链接器按 sh_info 切分局部/全局
    // 就会把这些 static 误当成可导出符号 —— 静默的语义错误, 比乱码更难查。
    //
    // (C) 的实现照搬同文件 x86_64 写者 build_elf_rel_x86_64 已验证过的做法:
    // **稳定**排序 + old→new 索引映射 + 重定位 sym_index 随之重映射。稳定是关键:
    // 当输入本来就满足"局部在前"时排序是恒等变换, 符号下标、.strtab 布局、
    // .rela.* 全都不变 ⇒ 之前已经正确的产物零漂移。
    let mut sym_order: Vec<usize> = (0..symbols.len()).collect();
    sym_order.sort_by_key(|&i| symbols[i].bind); // STB_LOCAL(0) < STB_GLOBAL(1) < STB_WEAK(2)
    let is_identity_order = sym_order
        .iter()
        .enumerate()
        .all(|(new_i, &old_i)| new_i == old_i);
    // 空符号占据下标 0, 故符号 i 的新下标 = 其在 sym_order 中的位置 + 1。
    let mut sym_index_map = vec![0u32; symbols.len()];
    for (new_i, &old_i) in sym_order.iter().enumerate() {
        sym_index_map[old_i] = (new_i + 1) as u32;
    }
    let n_locals = symbols.iter().filter(|s| s.bind == STB_LOCAL).count() as u32;
    let symtab_sh_info = n_locals + 1;

    let mut sym_name_off = vec![0u32];
    for &i in &sym_order {
        sym_name_off.push(strtab.len() as u32);
        strtab.extend_from_slice(symbols[i].name.as_bytes());
        strtab.push(0);
    }

    let mut symtab = Vec::with_capacity((symbols.len() + 1) * 24);
    // Elf64_Sym 固定 24 字节: st_name(4) + st_info(1) + st_other(1) + st_shndx(2)
    // + st_value(8) + st_size(8)。下标 0 的空符号六段全零 ⇒ 与端序无关, 直接写
    // 24 个 0 即可。
    // 历史缺陷: 这里曾按"4 + 填充 + 8"拼, 且填充 MSB 给 12、LSB 给 13, 于是
    // aarch64/riscv64 的空符号是 **25** 字节, 其后每条符号整体错位一格:
    // `.symtab` 的 sh_size=0x49=73 不是 24 的倍数, readelf/objdump -t 读出乱码名 +
    // BAD[...] 节索引, dcc 自研链接器 (src/link/object.rs 按 24 步进) 也跟着读错。
    // 之前为守"非 mips64 零漂移"护栏只修了 MSB 分支并把缺陷记入
    // docs/reference/backend_feature_matrix.md; 已修 LE 分支, 顺手把分叉彻底消除 ——
    // 全零填充本就不需要端序, 保留 `if is_be` 分叉只会让下一次再错一遍。
    symtab.extend_from_slice(&[0u8; 24]);
    for (slot, &i) in sym_order.iter().enumerate() {
        let sym = &symbols[i];
        symtab.extend_from_slice(&ew_u32(sym_name_off[slot + 1]));
        // st_info 的旧写法是 `sym.ty` (丢 bind) 且把 `bind | visibility << 4` 写进
        // st_other, 两个字段同时错: readelf 因此把所有全局函数显示成 LOCAL, 并给
        // 出 STV_INTERNAL/HIDDEN 这类凭空的可见性。
        symtab.push((sym.bind << 4) | (sym.ty & 0x0f));
        symtab.push(sym.visibility);
        symtab.extend_from_slice(&ew_u16(sym.section));
        symtab.extend_from_slice(&ew_u64(sym.value));
        symtab.extend_from_slice(&ew_u64(sym.size));
    }

    // 符号下标是 .rela.* 里 r_info 的高 32 位, 排序后必须同步重映射,
    // 否则重定位会指向另一个符号。偏移/加数/类型一律不变 ⇒ 漂移面严格限于
    // "符号槽位编号"这一种信息, 且仅在 is_identity_order == false 时出现。
    let remap_sym_index = |idx: u32| -> u32 {
        if is_identity_order {
            idx
        } else {
            // 后端的 sym_index 是 **1 基**（0 号是空符号），而 sym_index_map 按
            // 0 基位置建表 ⇒ 必须减 1 再查。此前直接按 idx 查表，一旦符号排序不是
            // 恒等（例如出现 .LC/.Lhi 这类局部符号），所有重定位都会指向前一个符号。
            sym_index_map.get(idx as usize - 1).copied().unwrap_or(idx)
        }
    };

    // Elf64_Rela 的三个字段都是元数据 (链接器按文件声明的端序解析), 必须跟随 ei_data;
    // 与之相对, text/rodata 里被重定位的**载荷**由各后端自行编码, 不在本函数职责内。
    let mut rela_text = Vec::new();
    for rel in relocations {
        rela_text.extend_from_slice(&ew_u64(rel.offset));
        let info = ((remap_sym_index(rel.sym_index) as u64) << 32) | (rel.rel_type as u64);
        rela_text.extend_from_slice(&ew_u64(info));
        rela_text.extend_from_slice(&ew_i64(rel.addend));
    }
    let mut rela_rodata = Vec::new();
    for rel in rodata_relocations {
        rela_rodata.extend_from_slice(&ew_u64(rel.offset));
        let info = ((remap_sym_index(rel.sym_index) as u64) << 32) | (rel.rel_type as u64);
        rela_rodata.extend_from_slice(&ew_u64(info));
        rela_rodata.extend_from_slice(&ew_i64(rel.addend));
    }

    let mut rela_data = Vec::new();
    for rel in rw.relocations {
        rela_data.extend_from_slice(&ew_u64(rel.offset));
        let info = ((remap_sym_index(rel.sym_index) as u64) << 32) | (rel.rel_type as u64);
        rela_data.extend_from_slice(&ew_u64(info));
        rela_data.extend_from_slice(&ew_i64(rel.addend));
    }

    let header_size = 64usize;
    let text_off = header_size;
    let rodata_off = align_up(text_off + text.len(), 8);
    let mut cursor = if emit_rodata {
        rodata_off + rodata.len()
    } else {
        rodata_off
    };
    let data_off = if has_rw {
        let off = align_up(cursor, rw.data_align.max(1) as usize);
        cursor = off + rw.data.len();
        off
    } else {
        cursor
    };
    // `.bss` 是 SHT_NOBITS: 不占文件字节, sh_offset 取当前光标即可
    let bss_off = cursor;
    let symtab_off = align_up(cursor, 8);
    cursor = symtab_off + symtab.len();
    let strtab_off = cursor;
    cursor = strtab_off + strtab.len();
    let shstrtab_off = cursor;
    cursor = shstrtab_off + shstr.len();
    let rela_text_off = align_up(cursor, 8);
    cursor = rela_text_off + rela_text.len();
    let rela_rodata_off = if rela_rodata.is_empty() {
        cursor
    } else {
        let off = align_up(cursor, 8);
        cursor = off + rela_rodata.len();
        off
    };
    let rela_data_off = if rela_data.is_empty() {
        cursor
    } else {
        let off = align_up(cursor, 8);
        cursor = off + rela_data.len();
        off
    };
    let mut extra_layout: Vec<(u32, u64, &ElfSection)> = Vec::new();
    for sec in extra_sections {
        let off = align_up(cursor, sec.align.max(1) as usize);
        let name = extra_names[extra_layout.len()];
        extra_layout.push((name, off as u64, sec));
        cursor = off + sec.data.len();
    }
    // COMDAT group sections (SHT_GROUP)
    let mut comdat_layout: Vec<(u32, u64, Vec<u8>)> = Vec::new();
    for (i, group) in comdat_groups.iter().enumerate() {
        let off = align_up(cursor, 4);
        let name = comdat_names[i];
        // Build SHT_GROUP data: GRP_COMDAT flag + member section indices
        // (Elf32_Word 数组, 字节序跟随 EI_DATA 而非宿主序)
        let mut data = Vec::with_capacity(4 + group.member_sec_indices.len() * 4);
        data.extend_from_slice(&ew_u32(GRP_COMDAT));
        for &sec_idx in &group.member_sec_indices {
            data.extend_from_slice(&ew_u32(sec_idx));
        }
        cursor = off + data.len();
        comdat_layout.push((name, off as u64, data));
    }
    let shoff = align_up(cursor, 8);

    // 节号一律**递增算**（原来是手写公式，加一节就要重推一遍，且极易与节头的
    // 书写顺序脱节）。顺序 = 下列变量的声明顺序 = 后面节头的书写顺序，三者同源。
    let mut next_idx: u16 = 1; // 0 号是 SHT_NULL
    next_idx += 1; // .text
    let rodata_idx = if emit_rodata {
        let i = next_idx;
        next_idx += 1;
        i
    } else {
        0
    };
    let data_idx = if has_rw {
        let i = next_idx;
        next_idx += 1;
        i
    } else {
        0
    };
    let _bss_idx = if has_rw {
        let i = next_idx;
        next_idx += 1;
        i
    } else {
        0
    };
    let symtab_idx = next_idx as u32;
    next_idx += 1;
    let strtab_idx = next_idx as u32;
    next_idx += 1;
    let shstrtab_idx = next_idx as u32;
    next_idx += 1;
    next_idx += 1; // .rela.text
    let _rela_rodata_idx = if rela_rodata.is_empty() {
        0
    } else {
        let i = next_idx;
        next_idx += 1;
        i
    };
    let _rela_data_idx = if rela_data.is_empty() {
        0
    } else {
        let i = next_idx;
        next_idx += 1;
        i
    };
    next_idx += extra_sections.len() as u16;
    next_idx += comdat_groups.len() as u16;
    next_idx += 1; // .note.GNU-stack
    let n_sections = next_idx as usize;

    let mut out = Vec::with_capacity(shoff + n_sections * 64);
    out.extend_from_slice(&ELFMAG);
    out.push(ELFCLASS64);
    out.push(ei_data);
    out.push(EV_CURRENT);
    out.push(0);
    out.extend_from_slice(&[0u8; 8]);
    out.extend_from_slice(&ew_u16(ET_REL));
    out.extend_from_slice(&ew_u16(e_machine));
    out.extend_from_slice(&ew_u32(1)); // e_version
    out.extend_from_slice(&ew_u64(0)); // e_entry (ET_REL 无入口)
    out.extend_from_slice(&ew_u64(0)); // e_phoff (目标文件无程序头)
    out.extend_from_slice(&ew_u64(shoff as u64));
    out.extend_from_slice(&ew_u32(0)); // e_flags
    out.extend_from_slice(&ew_u16(64)); // e_ehsize
    out.extend_from_slice(&ew_u16(0)); // e_phentsize
    out.extend_from_slice(&ew_u16(0)); // e_phnum
    out.extend_from_slice(&ew_u16(64)); // e_shentsize
    out.extend_from_slice(&ew_u16(n_sections as u16));
    out.extend_from_slice(&ew_u16(shstrtab_idx as u16)); // e_shstrndx

    pad_to(&mut out, text_off);
    out.extend_from_slice(text);
    if emit_rodata {
        pad_to(&mut out, rodata_off);
        out.extend_from_slice(rodata);
    }
    if has_rw {
        pad_to(&mut out, data_off);
        out.extend_from_slice(rw.data);
    }
    pad_to(&mut out, symtab_off);
    out.extend_from_slice(&symtab);
    pad_to(&mut out, strtab_off);
    out.extend_from_slice(&strtab);
    pad_to(&mut out, shstrtab_off);
    out.extend_from_slice(&shstr);
    pad_to(&mut out, rela_text_off);
    out.extend_from_slice(&rela_text);
    if !rela_rodata.is_empty() {
        pad_to(&mut out, rela_rodata_off);
        out.extend_from_slice(&rela_rodata);
    }
    if !rela_data.is_empty() {
        pad_to(&mut out, rela_data_off);
        out.extend_from_slice(&rela_data);
    }
    for (_, off, sec) in &extra_layout {
        pad_to(&mut out, *off as usize);
        out.extend_from_slice(&sec.data);
    }
    // Write COMDAT group section data (SHT_GROUP)
    for (_, off, data) in &comdat_layout {
        pad_to(&mut out, *off as usize);
        out.extend_from_slice(data);
    }
    pad_to(&mut out, shoff);

    // SHN_NULL 占位节头: 64 字节全零, 端序无从谈起 (但形参仍需显式给)。
    write_section_header(&mut out, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, is_be);
    write_section_header(
        &mut out,
        text_name,
        SHT_PROGBITS,
        SHF_ALLOC | SHF_EXECINSTR,
        0,
        text_off as u64,
        text.len() as u64,
        0,
        0,
        4,
        0,
        is_be,
    );
    if emit_rodata {
        write_section_header(
            &mut out,
            rodata_name,
            SHT_PROGBITS,
            SHF_ALLOC,
            0,
            rodata_off as u64,
            rodata.len() as u64,
            0,
            0,
            8,
            0,
            is_be,
        );
    }
    if has_rw {
        // [.data] 可写，占文件字节
        write_section_header(
            &mut out,
            data_name,
            SHT_PROGBITS,
            SHF_ALLOC | SHF_WRITE,
            0,
            data_off as u64,
            rw.data.len() as u64,
            0,
            0,
            rw.data_align.max(1),
            0,
            is_be,
        );
        // [.bss] SHT_NOBITS: 只有大小，没有文件内容
        write_section_header(
            &mut out,
            bss_name,
            SHT_NOBITS,
            SHF_ALLOC | SHF_WRITE,
            0,
            bss_off as u64,
            rw.bss_size,
            0,
            0,
            rw.bss_align.max(1),
            0,
            is_be,
        );
    }
    write_section_header(
        &mut out,
        symtab_name,
        SHT_SYMTAB,
        0,
        0,
        symtab_off as u64,
        symtab.len() as u64,
        strtab_idx,
        // sh_info 曾被写死为 1, 等价于宣称"除下标 0 的空符号外没有任何局部符号"。
        // 只要 TU 里有 static 函数/文件作用域 static 变量, 这个宣称就是假的:
        // 链接器以 sh_info 为界切分局部/全局, 于是排在 sh_info 之后的真局部符号
        // 会被当成全局处理。这里改成实算值 (与正文的排序判据同源, 二者不可能背离)。
        symtab_sh_info,
        8,
        24,
        is_be,
    );
    write_section_header(
        &mut out,
        strtab_name,
        SHT_STRTAB,
        0,
        0,
        strtab_off as u64,
        strtab.len() as u64,
        0,
        0,
        1,
        0,
        is_be,
    );
    write_section_header(
        &mut out,
        shstrtab_name,
        SHT_STRTAB,
        0,
        0,
        shstrtab_off as u64,
        shstr.len() as u64,
        0,
        0,
        1,
        0,
        is_be,
    );
    write_section_header(
        &mut out,
        rela_text_name,
        SHT_RELA,
        SHF_INFO_LINK,
        0,
        rela_text_off as u64,
        rela_text.len() as u64,
        symtab_idx,
        1,
        8,
        24,
        is_be,
    );
    if !rela_rodata.is_empty() {
        write_section_header(
            &mut out,
            rela_rodata_name,
            SHT_RELA,
            SHF_INFO_LINK,
            0,
            rela_rodata_off as u64,
            rela_rodata.len() as u64,
            symtab_idx,
            rodata_idx as u32,
            8,
            24,
            is_be,
        );
    }
    if !rela_data.is_empty() {
        write_section_header(
            &mut out,
            rela_data_name,
            SHT_RELA,
            SHF_INFO_LINK,
            0,
            rela_data_off as u64,
            rela_data.len() as u64,
            symtab_idx,
            data_idx as u32,
            8,
            24,
            is_be,
        );
    }
    for (name, off, sec) in &extra_layout {
        // Add SHF_GROUP flag if this section belongs to a COMDAT group
        let flags = if sec.group_name.is_some() {
            sec.flags | SHF_GROUP
        } else {
            sec.flags
        };
        write_section_header(
            &mut out,
            *name,
            sec.ty,
            flags,
            0,
            *off,
            sec.data.len() as u64,
            0,
            0,
            sec.align.max(1),
            0,
            is_be,
        );
    }
    // Write COMDAT group section headers (SHT_GROUP)
    for (name, off, data) in &comdat_layout {
        write_section_header(
            &mut out,
            *name,
            SHT_GROUP,
            0,
            0,
            *off,
            data.len() as u64,
            0,
            0,
            4,
            0,
            is_be,
        );
    }
    // [.note.GNU-stack] —— 零内容/零标志，字段与 GAS 逐字同形（见 x86_64 写者那条注释）。
    write_section_header(
        &mut out,
        note_stack_name,
        SHT_PROGBITS,
        0,
        0,
        (shstrtab_off + shstr.len()) as u64,
        0,
        0,
        0,
        1,
        0,
        is_be,
    );
    out
}

fn align_up(v: usize, align: usize) -> usize {
    (v + align - 1) & !(align - 1)
}

fn pad_to(buf: &mut Vec<u8>, target: usize) {
    while buf.len() < target {
        buf.push(0);
    }
}

// ET_REL 构建 (.o 文件)

/// 构建可重定位 ELF (x86-64)
///
/// 布局:
///   ELF Header (64B)
///   .text
///   .rodata (对齐 8)
///   .data (对齐 8)
///   .rela.text (对齐 8)
///   .rela.data (对齐 8)
///   .symtab (对齐 8)
///   .strtab
///   .shstrtab
///   节头表 (对齐 8)
pub fn build_elf_rel_x86_64(
    text: &[u8],
    rodata: &[u8],
    data: &[u8],
    bss_size: u64,
    tdata: &[u8],
    tbss_size: u64,
    text_align: u64,
    data_align: u64,
    bss_align: u64,
    tdata_align: u64,
    tbss_align: u64,
    symbols: &[ElfSym],
    relocations: &[ElfRela],
    extra_sections: &[ElfSection],
    data_relocations: &[ElfRela],
    extra_rela_sections: &[ExtraRelaSection],
    comdat_groups: &[ComdatGroup],
) -> Vec<u8> {
    // 节索引:
    // [0] SHT_NULL
    // [1] .text
    // [2] .rodata
    // [3] .data
    // [4] .bss
    // [5] .tdata
    // [6] .tbss
    // [7..7+N] extra sections
    // [7+N..7+N+G] SHT_GROUP sections (one per COMDAT group)
    // [7+N+G..7+N+G+M] extra rela sections
    // [7+N+G+M] .rela.text            (仅当 text 有重定位时存在)
    // [8+N+G+M] .rela.data            (仅当 data 有重定位时存在)
    // [9+N+G+M] .symtab
    // [10+N+G+M] .strtab
    // [11+N+G+M] .shstrtab
    // [12+N+G+M] .note.GNU-stack  (末位，见下)
    //
    // `.rela.text` 必须与 GAS 一致：**没有重定位就不发这个节**。空节本身会被链接器
    // 当作"已被消费的重定位节"跳过，看似无害；但它的 `sh_link` 指向 `.symtab`，而一个
    // 没有任何符号的 TU 只有那个空符号，`objcopy`/`strip` 这类工具会把这种"空符号表"
    // 整个删掉 —— 于是留下一条 `sh_link = 0` 的悬空 SHT_RELA 节头。GNU ld 不把它认作
    // 重定位节，转而把它当成普通输入节收进内核脚本的 `.rela.dyn : { *(.rela.*) }`，
    // 并在 `--emit-relocs` 收尾时把该输出节升级成 SHF_ALLOC —— 最终 vmlinux 的
    // `.rela.dyn` 变成"地址 0 的分配节"，链接报
    // `section '.rela.dyn' can't be allocated in segment 1`。
    // 实测 7.1 内核：17 个空 TU（mm/highmem.o、ipc/syscall.o …）各带一条这样的节。
    let n_extra = extra_sections.len() as u16;
    let n_comdat = comdat_groups.len() as u16;
    let n_extra_rela = extra_rela_sections.len() as u16;
    let has_rela_text = !relocations.is_empty();
    let rela_text_adj = if has_rela_text { 1 } else { 0 };
    let has_rela_data = !data_relocations.is_empty();
    let rela_data_adj = if has_rela_data { 1 } else { 0 };
    let _sh_rela: u16 = 7 + n_extra + n_comdat + n_extra_rela;
    let _sh_rela_data: u16 = 8 + n_extra + n_comdat + n_extra_rela;
    let sh_symtab: u16 = 7 + n_extra + n_comdat + n_extra_rela + rela_text_adj + rela_data_adj;
    let sh_strtab: u16 = sh_symtab + 1;
    let sh_shstrtab: u16 = sh_symtab + 2;
    // `.note.GNU-stack` 只能**追加**在固定表末尾：`.text`=1 … `.tbss`=6、自定义节从 7 起，
    // `codegen/x86_64/elf/resolve.rs` 里成片的 `7 + sec_idx` 依赖这个坐标，插在中间会把
    // 后面所有节号整体后移（与 `.tdata` 空节那次的处置同理）。
    let _sh_note_stack: u16 = sh_symtab + 3;
    let shnum: u16 = sh_symtab + 4;

    // 构建 .shstrtab (节名字符串表)
    let shstrtab = build_shstrtab_with_tls(extra_sections, extra_rela_sections, comdat_groups);

    // ELF 规范要求: .symtab 中所有 STB_LOCAL 符号必须出现在 GLOBAL/WEAK 之前
    // 按 bind 排序: STB_LOCAL(0) < STB_GLOBAL(1) < STB_WEAK(2)
    // 保留第一个 null 符号不动 (index 0)
    // 同时构建 old→new 索引映射, 用于重定位符号索引重排
    let mut sorted_symbols = symbols.to_vec();
    let mut sym_index_map: Vec<u32> = (0..symbols.len() as u32).collect();
    if sorted_symbols.len() > 1 {
        // 带原始索引的排序
        let null_sym = sorted_symbols.remove(0);
        let mut indexed: Vec<(usize, ElfSym)> = sorted_symbols
            .into_iter()
            .enumerate()
            .map(|(i, s)| (i + 1, s)) // +1 因为 null 符号被移除
            .collect();
        indexed.sort_by_key(|(_, s)| s.bind);
        // 构建映射: old_index → new_index
        for (new_idx, (old_idx, _)) in indexed.iter().enumerate() {
            sym_index_map[*old_idx] = (new_idx + 1) as u32; // +1 因为 null 符号在 index 0
        }
        sorted_symbols = indexed.into_iter().map(|(_, s)| s).collect();
        sorted_symbols.insert(0, null_sym);
    }

    // 重定位符号索引重排
    let remap_relocs = |relocs: &[ElfRela]| -> Vec<ElfRela> {
        relocs
            .iter()
            .map(|r| {
                let mut r2 = r.clone();
                if (r2.sym_index as usize) < sym_index_map.len() {
                    r2.sym_index = sym_index_map[r2.sym_index as usize];
                }
                r2
            })
            .collect()
    };
    let relocated_relocations = remap_relocs(relocations);
    let relocated_data_relocations = remap_relocs(data_relocations);
    let relocated_extra_rela_sections: Vec<ExtraRelaSection> = extra_rela_sections
        .iter()
        .map(|ers| {
            let mut ers2 = ers.clone();
            ers2.relocations = remap_relocs(&ers.relocations);
            ers2
        })
        .collect();

    // 构建 .strtab (符号名字符串表)
    let (strtab, sym_name_offsets) = build_strtab(&sorted_symbols);

    // 构建 .symtab 二进制
    let symtab_data = build_symtab(&sorted_symbols, &sym_name_offsets);

    // 构建 .rela.text
    let rela_data = build_rela(&relocated_relocations);
    // 构建 .rela.data
    let rela_data_data = build_rela(&relocated_data_relocations);
    // 构建额外 .rela 节
    let extra_rela_data: Vec<Vec<u8>> = relocated_extra_rela_sections
        .iter()
        .map(|ers| build_rela(&ers.relocations))
        .collect();

    // 计算各节偏移
    let mut offset: u64 = 64; // ELF header 后

    offset = align(offset, text_align.max(1));
    let text_off = offset;
    offset += text.len() as u64;

    // 对齐到 8
    offset = align(offset, 8);
    let rodata_off = offset;
    offset += rodata.len() as u64;

    offset = align(offset, data_align.max(1));
    let data_off = offset;
    offset += data.len() as u64;

    // .bss 不占文件空间
    offset = align(offset, bss_align.max(1));
    let bss_off = offset;
    offset += bss_size;

    offset = align(offset, tdata_align.max(1));
    let tdata_off = offset;
    offset += tdata.len() as u64;

    offset = align(offset, tbss_align.max(1));
    let tbss_off = offset;
    offset += tbss_size;

    // 自定义节
    let mut extra_offsets = Vec::with_capacity(extra_sections.len());
    for sec in extra_sections {
        offset = align(offset, sec.align.max(1));
        extra_offsets.push(offset);
        if sec.ty != SHT_NOBITS {
            offset += sec.data.len() as u64;
        }
    }

    // COMDAT group sections (SHT_GROUP)
    // Each SHT_GROUP section contains:
    //   - 4 bytes: flags (GRP_COMDAT = 1)
    //   - N * 4 bytes: section indices of member sections
    let mut comdat_data: Vec<Vec<u8>> = Vec::with_capacity(comdat_groups.len());
    let mut comdat_offsets: Vec<u64> = Vec::with_capacity(comdat_groups.len());
    for group in comdat_groups {
        offset = align(offset, 4);
        comdat_offsets.push(offset);
        let mut data = Vec::with_capacity(4 + group.member_sec_indices.len() * 4);
        data.extend_from_slice(&GRP_COMDAT.to_le_bytes());
        for &sec_idx in &group.member_sec_indices {
            data.extend_from_slice(&sec_idx.to_le_bytes());
        }
        offset += data.len() as u64;
        comdat_data.push(data);
    }

    // 额外 .rela 节
    let mut extra_rela_offsets = Vec::with_capacity(extra_rela_sections.len());
    for (i, _ers) in extra_rela_sections.iter().enumerate() {
        offset = align(offset, 8);
        extra_rela_offsets.push(offset);
        offset += extra_rela_data[i].len() as u64;
    }

    offset = align(offset, 8);
    let rela_off = offset;
    offset += rela_data.len() as u64;

    offset = align(offset, 8);
    let rela_data_off = offset;
    offset += rela_data_data.len() as u64;

    offset = align(offset, 8);
    let symtab_off = offset;
    offset += symtab_data.len() as u64;

    let strtab_off = offset;
    offset += strtab.len() as u64;

    let shstrtab_off = offset;
    offset += shstrtab.len() as u64;

    // 节头表
    offset = align(offset, 8);
    let shoff = offset;

    // 计算 local 符号数 (用于 symtab 的 sh_info)
    let n_locals = symbols.iter().filter(|s| s.bind == STB_LOCAL).count() as u32;

    // 开始组装输出
    let mut out = Vec::with_capacity(offset as usize + shnum as usize * 64);

    // ELF Header (64 bytes)
    out.extend_from_slice(&ELFMAG);
    out.push(ELFCLASS64); // ei_class
    out.push(ELFDATA2LSB); // ei_data
    out.push(EV_CURRENT); // ei_version
    out.push(0); // ei_osabi (SYSV)
    out.extend_from_slice(&[0u8; 8]); // ei_pad
    out.extend_from_slice(&ET_REL.to_le_bytes());
    out.extend_from_slice(&EM_X86_64.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes()); // e_version
    out.extend_from_slice(&0u64.to_le_bytes()); // e_entry (无入口)
    out.extend_from_slice(&0u64.to_le_bytes()); // e_phoff (无程序头)
    out.extend_from_slice(&shoff.to_le_bytes()); // e_shoff
    out.extend_from_slice(&0u32.to_le_bytes()); // e_flags
    out.extend_from_slice(&64u16.to_le_bytes()); // e_ehsize
    out.extend_from_slice(&0u16.to_le_bytes()); // e_phentsize
    out.extend_from_slice(&0u16.to_le_bytes()); // e_phnum
    out.extend_from_slice(&64u16.to_le_bytes()); // e_shentsize
    out.extend_from_slice(&shnum.to_le_bytes()); // e_shnum
    out.extend_from_slice(&sh_shstrtab.to_le_bytes()); // e_shstrndx

    // .text
    pad_to(&mut out, text_off as usize);
    out.extend_from_slice(text);

    // .rodata
    pad_to(&mut out, rodata_off as usize);
    out.extend_from_slice(rodata);

    // .data
    pad_to(&mut out, data_off as usize);
    out.extend_from_slice(data);

    // .tdata
    pad_to(&mut out, tdata_off as usize);
    out.extend_from_slice(tdata);

    // 自定义节
    for (i, sec) in extra_sections.iter().enumerate() {
        if sec.ty == SHT_NOBITS {
            continue;
        }
        pad_to(&mut out, extra_offsets[i] as usize);
        out.extend_from_slice(&sec.data);
    }

    // COMDAT group sections
    for (i, _group) in comdat_groups.iter().enumerate() {
        pad_to(&mut out, comdat_offsets[i] as usize);
        out.extend_from_slice(&comdat_data[i]);
    }

    // 额外 .rela 节
    for (i, _ers) in extra_rela_sections.iter().enumerate() {
        pad_to(&mut out, extra_rela_offsets[i] as usize);
        out.extend_from_slice(&extra_rela_data[i]);
    }

    // .rela.text
    if has_rela_text {
        pad_to(&mut out, rela_off as usize);
        out.extend_from_slice(&rela_data);
    }

    // .rela.data
    if has_rela_data {
        pad_to(&mut out, rela_data_off as usize);
        out.extend_from_slice(&rela_data_data);
    }

    // .symtab
    pad_to(&mut out, symtab_off as usize);
    out.extend_from_slice(&symtab_data);

    // .strtab
    out.extend_from_slice(&strtab);

    // .shstrtab
    out.extend_from_slice(&shstrtab);

    // 节头表
    pad_to(&mut out, shoff as usize);

    // [0] SHT_NULL
    write_sh_null(&mut out);

    // [1] .text
    write_section_header(
        &mut out,
        1,
        SHT_PROGBITS,
        SHF_ALLOC | SHF_EXECINSTR,
        0,
        text_off,
        text.len() as u64,
        0,
        0,
        text_align.max(1),
        0,
        false,
    );

    // [2] .rodata
    write_section_header(
        &mut out,
        7,
        SHT_PROGBITS,
        SHF_ALLOC,
        0,
        rodata_off,
        rodata.len() as u64,
        0,
        0,
        8,
        0,
        false,
    );

    // [3] .data
    write_section_header(
        &mut out,
        15,
        SHT_PROGBITS,
        SHF_ALLOC | SHF_WRITE,
        0,
        data_off,
        data.len() as u64,
        0,
        0,
        data_align.max(1),
        0,
        false,
    );

    // [4] .bss
    write_section_header(
        &mut out,
        21,
        SHT_NOBITS,
        SHF_ALLOC | SHF_WRITE,
        0,
        bss_off,
        bss_size,
        0,
        0,
        bss_align.max(1),
        0,
        false,
    );

    // [5] .tdata
    //
    // **没有 TLS 内容时不得带 SHF_ALLOC**（`tdata.is_empty()` / `tbss_size == 0`）。
    // GAS 在这种情况下根本不建这个节（实测 gcc 的 `init/version-timestamp.o` 里没有
    // `.tdata`/`.tbss`），而本写入器的节号是**固定表**（`.text`=1 … `.tdata`=5 `.tbss`=6，
    // 自定义节从 7 起，`resolve.rs` 里成片的 `7 + sec_idx` / 「`.rodata` 节号=2」都依赖
    // 它），所以不能靠「少写一条节表项」对齐 GAS —— 那会把后面所有节号整体前移。
    // 保留表项、去掉分配标志是等价做法：非 ALLOC 的节不进入 ld 的段分配，也就不会被
    // 当孤儿节塞进 LOAD 段。实测 `full17` 少了这一步，最终链接先死在
    // `ld: .tmp_vmlinux1: section '.tdata' can't be allocated in segment 1 LOAD: .data …
    // .modinfo .tdata .tbss`，前面还带着 6 条 orphan 警告（来源 `vmlinux.o` /
    // `.vmlinux.export.o` / `init/version-timestamp.o`）—— 即**未定义引用清零也过不了
    // 这一道**：内核的 TLS 输出节归 `PT_TLS`，被孤儿处理排到 LOAD 段末尾直接报错。
    //
    // 11-04 补：只去 ALLOC 还不够。ld 2.42 的 `--orphan-handling=error`（本配置
    // `CONFIG_LD_ORPHAN_WARN_LEVEL=error`）仍会把名为 `.tdata`/`.tbss` 的非 ALLOC
    // 输入节当孤儿报错（实现在 bfd 的 `lang_place_orphans`，只跳过 SEC_EXCLUDE 与
    // debug 节；实测 `init/main.o` 的 `.tdata`/`.tbss` 报 unplaced orphan section）。
    // 所以空节带 `SHF_EXCLUDE`（0x80000000，GNU 扩展，ld 直接丢弃）：节类型与节名
    // 保持原样（`gnu_stack_note_section_matches_gas` / `tls_model_attr…` 按名断言
    // 节号 6 与 `.tdata` 是 PROGBITS），只把「进入链接」这件事关掉。
    let tdata_empty = tdata.is_empty();
    write_section_header(
        &mut out,
        26,
        SHT_PROGBITS,
        if tdata_empty {
            SHF_EXCLUDE
        } else {
            SHF_ALLOC | SHF_WRITE | SHF_TLS
        },
        0,
        tdata_off,
        tdata.len() as u64,
        0,
        0,
        tdata_align.max(1),
        0,
        false,
    );

    // [6] .tbss
    let tbss_empty = tbss_size == 0;
    write_section_header(
        &mut out,
        33,
        SHT_NOBITS,
        if tbss_empty {
            SHF_EXCLUDE
        } else {
            SHF_ALLOC | SHF_WRITE | SHF_TLS
        },
        0,
        tbss_off,
        tbss_size,
        0,
        0,
        tbss_align.max(1),
        0,
        false,
    );

    // 节名在 `.shstrtab` 里的偏移：**前缀和一次算完**。
    //
    // 以前每个节都现场累加「前面所有节名的长度」（下面 `shstrtab_name_offset` 是 O(i)），
    // 对普通 TU 无所谓，但 `.vmlinux.export.o` 是 1.4 万个导出符号 × 3 个
    // `.section "___ksymtab+…"/"___kcrctab+…"/"___kflagstab+…"` ⇒ **4.2 万个自定义节**：
    // 求和变成 O(n²)，实测这个 TU 单文件烧 17 分钟 100% CPU 还没吐出 .o（gcc 同文件
    // 约 1 分钟）。改成前缀和是 O(n)。顺序必须与 `build_shstrtab_with_tls` 逐字一致：
    // base(39) + extra_sections + comdat_groups + extra_rela_sections。
    let mut off = 39u32;
    let extra_name_offsets: Vec<u32> = extra_sections
        .iter()
        .map(|s| {
            let at = off;
            off += s.name.len() as u32 + 1;
            at
        })
        .collect();
    let comdat_name_offsets: Vec<u32> = comdat_groups
        .iter()
        .map(|g| {
            let at = off;
            off += format!(".group.{}", g.signature).len() as u32 + 1;
            at
        })
        .collect();
    let rela_name_offsets: Vec<u32> = extra_rela_sections
        .iter()
        .map(|s| {
            let at = off;
            off += s.name.len() as u32 + 1;
            at
        })
        .collect();

    // [7..7+N] 自定义节
    for (i, sec) in extra_sections.iter().enumerate() {
        let name_off = extra_name_offsets[i];
        // Add SHF_GROUP flag if this section belongs to a COMDAT group
        let flags = if sec.group_name.is_some() {
            sec.flags | SHF_GROUP
        } else {
            sec.flags
        };
        write_section_header(
            &mut out,
            name_off,
            sec.ty,
            flags,
            0,
            extra_offsets[i],
            sec.data.len() as u64,
            0,
            0,
            sec.align,
            0,
            false,
        );
    }

    // [7+N..7+N+G] COMDAT group sections (SHT_GROUP)
    for (i, group) in comdat_groups.iter().enumerate() {
        // Section name: .group.<signature>
        let _group_name = format!(".group.{}", group.signature);
        let name_off = comdat_name_offsets[i];
        // sh_info: index of the signature symbol in .symtab
        // For simplicity, we use 0 (no signature symbol)
        // A proper implementation would find the symbol index for group.signature
        write_section_header(
            &mut out,
            name_off,
            SHT_GROUP,
            0,
            0, // sh_info: signature symbol index (0 = no signature)
            comdat_offsets[i],
            comdat_data[i].len() as u64,
            0,
            0,
            4,
            0,
            false,
        );
    }

    // [7+N+G..7+N+G+M] 额外 .rela 节
    for (i, ers) in extra_rela_sections.iter().enumerate() {
        let name_off = rela_name_offsets[i];
        write_section_header(
            &mut out,
            name_off,
            SHT_RELA,
            SHF_INFO_LINK,
            0,
            extra_rela_offsets[i],
            extra_rela_data[i].len() as u64,
            sh_symtab as u32,
            ers.target_sec_index,
            8,
            24,
            false,
        );
    }

    // [.rela.text]
    // `off` 此刻正好是「base + extra + comdat + rela」的全部长度（上面三段前缀和累加的
    // 结果），直接当固定节名的起点。旧写法自己重算了一遍且**漏了 comdat**，只要有
    // COMDAT group，`.rela.text` 之后的名字就会指向字符串表中间。
    let base_off: u32 = off;
    let rela_text_name_off = base_off;
    let rela_data_name_off = rela_text_name_off + ".rela.text".len() as u32 + 1;
    let symtab_name_off = rela_data_name_off + ".rela.data".len() as u32 + 1;
    let strtab_name_off = symtab_name_off + ".symtab".len() as u32 + 1;
    let shstrtab_name_off_val = strtab_name_off + ".strtab".len() as u32 + 1;
    let note_stack_name_off = shstrtab_name_off_val + ".shstrtab".len() as u32 + 1;
    // [.rela.text] —— 仅当 text 有重定位；理由见函数开头的节索引注释
    if has_rela_text {
        write_section_header(
            &mut out,
            rela_text_name_off,
            SHT_RELA,
            SHF_INFO_LINK,
            0,
            rela_off,
            rela_data.len() as u64,
            sh_symtab as u32,
            1,
            8,
            24,
            false,
        );
    }

    // [.rela.data]
    if has_rela_data {
        write_section_header(
            &mut out,
            rela_data_name_off,
            SHT_RELA,
            SHF_INFO_LINK,
            0,
            rela_data_off,
            rela_data_data.len() as u64,
            sh_symtab as u32,
            3,
            8,
            24, // sh_info=3 → .data 节索引
            false,
        );
    }

    // [.symtab]
    write_section_header(
        &mut out,
        symtab_name_off,
        SHT_SYMTAB,
        0,
        0,
        symtab_off,
        symtab_data.len() as u64,
        sh_strtab as u32,
        n_locals,
        8,
        24,
        false,
    );

    // [.strtab]
    write_section_header(
        &mut out,
        strtab_name_off,
        SHT_STRTAB,
        0,
        0,
        strtab_off,
        strtab.len() as u64,
        0,
        0,
        1,
        0,
        false,
    );

    // [.shstrtab]
    write_section_header(
        &mut out,
        shstrtab_name_off_val,
        SHT_STRTAB,
        0,
        0,
        shstrtab_off,
        shstrtab.len() as u64,
        0,
        0,
        1,
        0,
        false,
    );

    // [.note.GNU-stack] —— 零内容、零标志的 SHT_PROGBITS，与 GAS 对每个 C 文件补的那条
    // 逐字段同形（实测 gcc 的 `init/version-timestamp.o`：
    // `.note.GNU-stack PROGBITS … 000000 00 (无 flags) 0 0 1`）。
    //
    // 为什么必须发：GAS 只在该节**存在且 sh_flags 为 0** 时才认定栈不可执行；缺节的对象
    // 会让 `ld` 报 `warning: missing .note.GNU-stack section implies executable stack`，
    // 内核 `ld -r` 阶段因此刷一整片告警，而 `driver.rs` 那侧只好硬塞 `-Wl,-z,noexecstack`
    // 绕行。补上之后警告消失、绕行也不必了，产物同时与 gcc 同形。
    write_section_header(
        &mut out,
        note_stack_name_off,
        SHT_PROGBITS,
        0,
        0,
        // 零长度节没有内容，偏移直接取 .shstrtab 之后（GAS 也这么放，见上面实测：
        // sh_offset 0x373 落在 .comment 尾部，本身不对齐）。
        shstrtab_off + shstrtab.len() as u64,
        0,
        0,
        0,
        1,
        0,
        false,
    );

    out
}

// 辅助函数

fn align(v: u64, a: u64) -> u64 {
    (v + a - 1) & !(a - 1)
}

/// 构建 .shstrtab（含 .tdata / .tbss）
fn build_shstrtab_with_tls(
    extra_sections: &[ElfSection],
    extra_rela_sections: &[ExtraRelaSection],
    comdat_groups: &[ComdatGroup],
) -> Vec<u8> {
    let mut s = vec![0u8];
    for name in &[".text", ".rodata", ".data", ".bss", ".tdata", ".tbss"] {
        s.extend_from_slice(name.as_bytes());
        s.push(0);
    }
    for sec in extra_sections {
        s.extend_from_slice(sec.name.as_bytes());
        s.push(0);
    }
    // COMDAT group section names
    for group in comdat_groups {
        let group_name = format!(".group.{}", group.signature);
        s.extend_from_slice(group_name.as_bytes());
        s.push(0);
    }
    for sec in extra_rela_sections {
        s.extend_from_slice(sec.name.as_bytes());
        s.push(0);
    }
    for name in &[
        ".rela.text",
        ".rela.data",
        ".symtab",
        ".strtab",
        ".shstrtab",
        ".note.GNU-stack",
    ] {
        s.extend_from_slice(name.as_bytes());
        s.push(0);
    }
    s
}

/// 构建 .shstrtab: 所有节名的字符串表
fn build_shstrtab(
    extra_sections: &[ElfSection],
    extra_rela_sections: &[ExtraRelaSection],
    comdat_groups: &[ComdatGroup],
) -> Vec<u8> {
    build_shstrtab_with_tls(extra_sections, extra_rela_sections, comdat_groups)
}

/// 构建 .strtab (符号名字符串表)
/// 返回 (strtab 数据, 每个符号名在 strtab 中的偏移)
fn build_strtab(symbols: &[ElfSym]) -> (Vec<u8>, Vec<u32>) {
    let mut strtab = vec![0u8]; // 初始 \0
    let mut offsets = Vec::with_capacity(symbols.len());
    for sym in symbols {
        if sym.name.is_empty() {
            offsets.push(0);
        } else {
            offsets.push(strtab.len() as u32);
            strtab.extend_from_slice(sym.name.as_bytes());
            strtab.push(0);
        }
    }
    (strtab, offsets)
}

/// 构建 .symtab 二进制数据
/// 每个 Elf64_Sym 24 字节:
///   u32 st_name, u8 st_info, u8 st_other, u16 st_shndx, u64 st_value, u64 st_size
fn build_symtab(symbols: &[ElfSym], name_offsets: &[u32]) -> Vec<u8> {
    let mut data = Vec::with_capacity(symbols.len() * 24);
    for (i, sym) in symbols.iter().enumerate() {
        let st_name = name_offsets[i];
        let st_info = (sym.bind << 4) | sym.ty;
        let st_other = sym.visibility;
        let st_shndx = sym.section;
        data.extend_from_slice(&st_name.to_le_bytes());
        data.push(st_info);
        data.push(st_other);
        data.extend_from_slice(&st_shndx.to_le_bytes());
        data.extend_from_slice(&sym.value.to_le_bytes());
        data.extend_from_slice(&sym.size.to_le_bytes());
    }
    data
}

/// 构建 .rela.text 二进制数据
/// 每个 Elf64_Rela 24 字节:
///   u64 r_offset, u64 r_info (sym<<32 | type), i64 r_addend
fn build_rela(relocations: &[ElfRela]) -> Vec<u8> {
    let mut data = Vec::with_capacity(relocations.len() * 24);
    for rel in relocations {
        data.extend_from_slice(&rel.offset.to_le_bytes());
        let r_info = ((rel.sym_index as u64) << 32) | (rel.rel_type as u64);
        data.extend_from_slice(&r_info.to_le_bytes());
        data.extend_from_slice(&rel.addend.to_le_bytes());
    }
    data
}

fn write_sh_null(out: &mut Vec<u8>) {
    // 64 bytes of zeros
    out.extend_from_slice(&[0u8; 64]);
}

/// 写一条 ELF64 节头表项 (64 字节)。
///
/// `is_be` 为何必须由调用方显式传入而不是从 `out` 缓冲嗅探 e_ident:
/// `build_elf_exec_x86_64` 先用零占位开辟头部、写完节头表后才回填 e_ident,
/// 嗅探会错拿全零字节当端序声明。写 ELF64 元数据时"文件自己声明的 EI_DATA"
/// 只有一个合法来源 —— 生产者传入的那个; mips64 就是靠它从"自称大端、正文小端"
/// 不可解析状态恢复的 (与 ELF32 侧 write_section_header32 的 is_be 形参对称)。
fn write_section_header(
    out: &mut Vec<u8>,
    sh_name: u32,
    sh_type: u32,
    sh_flags: u32,
    sh_addr: u64,
    sh_offset: u64,
    sh_size: u64,
    sh_link: u32,
    sh_info: u32,
    sh_addralign: u64,
    sh_entsize: u64,
    is_be: bool,
) {
    let w32 = |v: u32| -> [u8; 4] {
        if is_be {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        }
    };
    let w64 = |v: u64| -> [u8; 8] {
        if is_be {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        }
    };
    out.extend_from_slice(&w32(sh_name)); // 4
    out.extend_from_slice(&w32(sh_type)); // 4
    out.extend_from_slice(&w64(sh_flags as u64)); // 8 — ELF64 sh_flags is Xword
    out.extend_from_slice(&w64(sh_addr)); // 8
    out.extend_from_slice(&w64(sh_offset)); // 8
    out.extend_from_slice(&w64(sh_size)); // 8
    out.extend_from_slice(&w32(sh_link)); // 4
    out.extend_from_slice(&w32(sh_info)); // 4
    out.extend_from_slice(&w64(sh_addralign)); // 8
    out.extend_from_slice(&w64(sh_entsize)); // 8
                                             // Total: 4+4+8+8+8+8+4+4+8+8 = 64 bytes
}

/// 从 ET_REL ELF64 目标文件中按节名读取载荷（供 LTO 摘要提取等）。
pub fn read_section_data(elf: &[u8], section_name: &str) -> Option<Vec<u8>> {
    if elf.len() < 64 || elf.get(0..4)? != ELFMAG || elf[4] != ELFCLASS64 {
        return None;
    }
    let shoff = u64::from_le_bytes(elf.get(40..48)?.try_into().ok()?);
    let shentsize = u16::from_le_bytes(elf.get(58..60)?.try_into().ok()?) as u64;
    let shnum = u16::from_le_bytes(elf.get(60..62)?.try_into().ok()?) as usize;
    let shstrndx = u16::from_le_bytes(elf.get(62..64)?.try_into().ok()?) as usize;
    if shnum == 0 || shstrndx >= shnum || shentsize < 64 {
        return None;
    }
    let shstr_hdr = shoff as usize + shstrndx * shentsize as usize;
    if shstr_hdr + 64 > elf.len() {
        return None;
    }
    let shstr_off =
        u64::from_le_bytes(elf[shstr_hdr + 24..shstr_hdr + 32].try_into().ok()?) as usize;
    let shstr_size =
        u64::from_le_bytes(elf[shstr_hdr + 32..shstr_hdr + 40].try_into().ok()?) as usize;
    if shstr_off + shstr_size > elf.len() {
        return None;
    }
    let shstrtab = &elf[shstr_off..shstr_off + shstr_size];

    for i in 0..shnum {
        let base = shoff as usize + i * shentsize as usize;
        if base + 64 > elf.len() {
            break;
        }
        let name_idx = u32::from_le_bytes(elf[base..base + 4].try_into().ok()?) as usize;
        let name = read_cstr(shstrtab, name_idx)?;
        if name != section_name {
            continue;
        }
        let data_off = u64::from_le_bytes(elf[base + 24..base + 32].try_into().ok()?) as usize;
        let data_size = u64::from_le_bytes(elf[base + 32..base + 40].try_into().ok()?) as usize;
        if data_off + data_size > elf.len() {
            return None;
        }
        return Some(elf[data_off..data_off + data_size].to_vec());
    }
    None
}

/// 从 ET_REL 目标文件的 .rela.* 节收集被引用的符号名（供 LTO 引用标记）。
pub fn referenced_symbol_names(elf: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    if elf.len() < 64 || elf.get(0..4) != Some(&ELFMAG) || elf[4] != ELFCLASS64 {
        return out;
    }
    let shoff = match u64::from_le_bytes(
        elf.get(40..48)
            .and_then(|s| s.try_into().ok())
            .unwrap_or([0; 8]),
    ) {
        v if v > 0 => v as usize,
        _ => return out,
    };
    let shentsize = u16::from_le_bytes(
        elf.get(58..60)
            .and_then(|s| s.try_into().ok())
            .unwrap_or([0; 2]),
    ) as usize;
    let shnum = u16::from_le_bytes(
        elf.get(60..62)
            .and_then(|s| s.try_into().ok())
            .unwrap_or([0; 2]),
    ) as usize;
    let shstrndx = u16::from_le_bytes(
        elf.get(62..64)
            .and_then(|s| s.try_into().ok())
            .unwrap_or([0; 2]),
    ) as usize;
    if shnum == 0 || shentsize < 64 || shstrndx >= shnum {
        return out;
    }

    let mut sections: Vec<(String, u32, u64, u64, u64)> = Vec::new(); // name, type, offset, size, entsize
    let shstr_hdr = shoff + shstrndx * shentsize;
    if shstr_hdr + 64 > elf.len() {
        return out;
    }
    let shstr_off =
        u64::from_le_bytes(elf[shstr_hdr + 24..shstr_hdr + 32].try_into().unwrap()) as usize;
    let shstr_size =
        u64::from_le_bytes(elf[shstr_hdr + 32..shstr_hdr + 40].try_into().unwrap()) as usize;
    if shstr_off + shstr_size > elf.len() {
        return out;
    }
    let shstrtab = &elf[shstr_off..shstr_off + shstr_size];

    let mut symtab: Option<(usize, usize, u64)> = None; // offset, size, entsize
    let mut strtab: Option<(usize, usize)> = None;

    for i in 0..shnum {
        let base = shoff + i * shentsize;
        if base + 64 > elf.len() {
            break;
        }
        let name_idx = u32::from_le_bytes(elf[base..base + 4].try_into().unwrap()) as usize;
        let sh_type = u32::from_le_bytes(elf[base + 4..base + 8].try_into().unwrap());
        let data_off = u64::from_le_bytes(elf[base + 24..base + 32].try_into().unwrap()) as usize;
        let data_size = u64::from_le_bytes(elf[base + 32..base + 40].try_into().unwrap()) as usize;
        let entsize = u64::from_le_bytes(elf[base + 56..base + 64].try_into().unwrap());
        let name = read_cstr(shstrtab, name_idx).unwrap_or("").to_string();
        sections.push((name.clone(), sh_type, data_off as u64, data_size as u64, entsize));
        if name == ".symtab" {
            symtab = Some((data_off, data_size, entsize));
        } else if name == ".strtab" {
            strtab = Some((data_off, data_size));
        }
    }

    let (sym_off, sym_size, sym_entsize) = match symtab {
        Some(v) if v.2 >= 24 => v,
        _ => return out,
    };
    let (str_off, str_size) = match strtab {
        Some(v) => v,
        _ => return out,
    };
    if sym_off + sym_size > elf.len() || str_off + str_size > elf.len() {
        return out;
    }
    let symtab_data = &elf[sym_off..sym_off + sym_size];
    let strtab_data = &elf[str_off..str_off + str_size];
    let sym_count = sym_size / sym_entsize as usize;

    let mut sym_names: Vec<String> = vec![String::new(); sym_count];
    for (i, name) in sym_names.iter_mut().enumerate() {
        let base = i * sym_entsize as usize;
        if base + 24 > symtab_data.len() {
            break;
        }
        let name_idx = u32::from_le_bytes(symtab_data[base..base + 4].try_into().unwrap()) as usize;
        *name = read_cstr(strtab_data, name_idx).unwrap_or("").to_string();
    }

    let mut seen = std::collections::HashSet::new();
    for (name, sh_type, data_off, data_size, entsize) in &sections {
        if *sh_type != SHT_RELA || !name.starts_with(".rela") || *entsize < 24 {
            continue;
        }
        let off = *data_off as usize;
        let end = off + *data_size as usize;
        if end > elf.len() {
            continue;
        }
        let mut pos = off;
        while pos + 24 <= end {
            let info = u64::from_le_bytes(elf[pos + 8..pos + 16].try_into().unwrap());
            let sym_idx = (info >> 32) as usize;
            if sym_idx > 0 && sym_idx < sym_names.len() {
                let sym_name = &sym_names[sym_idx];
                if !sym_name.is_empty() && seen.insert(sym_name.clone()) {
                    out.push(sym_name.clone());
                }
            }
            pos += *entsize as usize;
        }
    }
    out
}

fn read_cstr(data: &[u8], off: usize) -> Option<&str> {
    let end = data.get(off..)?.iter().position(|&b| b == 0)?;
    std::str::from_utf8(&data[off..off + end]).ok()
}

/// 从 ET_REL 目标文件的 .symtab 收集 STB_GLOBAL / STB_WEAK 符号名。
///
/// 供 `-r --gc-sections` 通路用 `-u <name>` 把每个全局符号都定为
/// root, 让宿主 ld 不会因为"无 root"而直接拒绝.
pub fn global_symbol_names(elf: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    if elf.len() < 64 || elf.get(0..4) != Some(&ELFMAG) || elf[4] != ELFCLASS64 {
        return out;
    }
    let shoff = match u64::from_le_bytes(
        elf.get(40..48)
            .and_then(|s| s.try_into().ok())
            .unwrap_or([0; 8]),
    ) {
        v if v > 0 => v as usize,
        _ => return out,
    };
    let shentsize = u16::from_le_bytes(
        elf.get(58..60)
            .and_then(|s| s.try_into().ok())
            .unwrap_or([0; 2]),
    ) as usize;
    let shnum = u16::from_le_bytes(
        elf.get(60..62)
            .and_then(|s| s.try_into().ok())
            .unwrap_or([0; 2]),
    ) as usize;
    let shstrndx = u16::from_le_bytes(
        elf.get(62..64)
            .and_then(|s| s.try_into().ok())
            .unwrap_or([0; 2]),
    ) as usize;
    if shnum == 0 || shentsize < 64 || shstrndx >= shnum {
        return out;
    }
    let shstr_hdr = shoff + shstrndx * shentsize;
    if shstr_hdr + 64 > elf.len() {
        return out;
    }
    let shstr_off =
        u64::from_le_bytes(elf[shstr_hdr + 24..shstr_hdr + 32].try_into().unwrap()) as usize;
    let shstr_size =
        u64::from_le_bytes(elf[shstr_hdr + 32..shstr_hdr + 40].try_into().unwrap()) as usize;
    if shstr_off + shstr_size > elf.len() {
        return out;
    }
    let shstrtab = &elf[shstr_off..shstr_off + shstr_size];

    let mut symtab: Option<(usize, usize, u64)> = None;
    let mut strtab: Option<(usize, usize)> = None;
    for i in 0..shnum {
        let base = shoff + i * shentsize;
        if base + 64 > elf.len() {
            break;
        }
        let name_idx = u32::from_le_bytes(elf[base..base + 4].try_into().unwrap()) as usize;
        let sh_type = u32::from_le_bytes(elf[base + 4..base + 8].try_into().unwrap());
        let data_off = u64::from_le_bytes(elf[base + 24..base + 32].try_into().unwrap()) as usize;
        let data_size = u64::from_le_bytes(elf[base + 32..base + 40].try_into().unwrap()) as usize;
        let entsize = u64::from_le_bytes(elf[base + 56..base + 64].try_into().unwrap());
        let name = read_cstr(shstrtab, name_idx).unwrap_or("").to_string();
        if name == ".symtab" && sh_type == SHT_SYMTAB {
            symtab = Some((data_off, data_size, entsize));
        } else if name == ".strtab" {
            strtab = Some((data_off, data_size));
        }
    }

    let (sym_off, sym_size, sym_entsize) = match symtab {
        Some(v) if v.2 >= 24 => v,
        _ => return out,
    };
    let (str_off, str_size) = match strtab {
        Some(v) => v,
        _ => return out,
    };
    if sym_off + sym_size > elf.len() || str_off + str_size > elf.len() {
        return out;
    }
    let symtab_data = &elf[sym_off..sym_off + sym_size];
    let strtab_data = &elf[str_off..str_off + str_size];
    let sym_count = sym_size / sym_entsize as usize;
    let mut seen = std::collections::HashSet::new();
    for i in 0..sym_count {
        let base = i * sym_entsize as usize;
        if base + 24 > symtab_data.len() {
            break;
        }
        let st_name = u32::from_le_bytes(symtab_data[base..base + 4].try_into().unwrap()) as usize;
        let st_info = symtab_data[base + 4];
        let st_shndx = u16::from_le_bytes(symtab_data[base + 6..base + 8].try_into().unwrap());
        let st_value = u64::from_le_bytes(symtab_data[base + 8..base + 16].try_into().unwrap());
        let st_size = u64::from_le_bytes(symtab_data[base + 16..base + 24].try_into().unwrap());
        let bind = st_info >> 4;
        // STB_GLOBAL=1 / STB_WEAK=2
        if bind != 1 && bind != 2 {
            continue;
        }
        // 跳过 UNDEF 且 size=0 且 value=0 的"声明"空符号
        if st_shndx == 0 && st_value == 0 && st_size == 0 {
            continue;
        }
        let name = read_cstr(strtab_data, st_name).unwrap_or("").to_string();
        if name.is_empty() {
            continue;
        }
        if seen.insert(name.clone()) {
            out.push(name);
        }
    }
    out
}

/// MIPS64 ET_REL .o (ELF64, big-endian)
pub fn build_elf_rel_mips64(
    text: &[u8],
    rodata: &[u8],
    symbols: &[ElfSym],
    relocations: &[ElfRela],
    rodata_relocations: &[ElfRela],
    extra_sections: &[ElfSection],
) -> Vec<u8> {
    build_elf_rel_generic(
        EM_MIPS,
        text,
        rodata,
        &ElfRwData::EMPTY,
        symbols,
        relocations,
        rodata_relocations,
        extra_sections,
        &[], // no COMDAT groups for MIPS64 yet
        ELFDATA2MSB,
    )
}

// ELF32 构建器 (MIPS32 / ARM)

/// 通用 ELF32 ET_REL 构建器
///
/// 布局:
///   ELF Header (52B)
///   .text
///   .rodata (对齐 4)
///   .symtab (对齐 4)
///   .strtab
///   .shstrtab
///   .rel.text (对齐 4)
///   .rel.rodata (可选, 对齐 4)
///   自定义节
///   节头表 (对齐 4)
fn build_elf32_rel_generic(
    e_machine: u16,
    ei_data: u8,
    text: &[u8],
    rodata: &[u8],
    symbols: &[ElfSym],
    relocations: &[ElfRela],
    rodata_relocations: &[ElfRela],
    extra_sections: &[ElfSection],
) -> Vec<u8> {
    let is_be = ei_data == ELFDATA2MSB;
    let ew_u16 = |v: u16| -> [u8; 2] {
        if is_be {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        }
    };
    let ew_u32 = |v: u32| -> [u8; 4] {
        if is_be {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        }
    };
    let mut shstr = vec![0u8];
    let mut strtab = vec![0u8];
    let sec_name_off = |buf: &mut Vec<u8>, name: &str| -> u32 {
        let off = buf.len() as u32;
        buf.extend_from_slice(name.as_bytes());
        buf.push(0);
        off
    };
    let text_name = sec_name_off(&mut shstr, ".text");
    let rodata_name = if rodata.is_empty() {
        0
    } else {
        sec_name_off(&mut shstr, ".rodata")
    };
    let symtab_name = sec_name_off(&mut shstr, ".symtab");
    let strtab_name = sec_name_off(&mut shstr, ".strtab");
    let shstrtab_name = sec_name_off(&mut shstr, ".shstrtab");
    let rel_text_name = sec_name_off(&mut shstr, ".rel.text");
    let rel_rodata_name = if rodata_relocations.is_empty() {
        0
    } else {
        sec_name_off(&mut shstr, ".rel.rodata")
    };
    let extra_names: Vec<u32> = extra_sections
        .iter()
        .map(|s| sec_name_off(&mut shstr, &s.name))
        .collect();
    // `.note.GNU-stack`：与上面两个 ET_REL 写者同一条规则（一律追加在节表末尾）。
    let note_stack_name = sec_name_off(&mut shstr, ".note.GNU-stack");

    // .symtab: ELF32 与 ELF64 的 gABI 两条硬约束
    // (C) 排布: 所有 STB_LOCAL 必须整体排在首个 GLOBAL/WEAK 之前, 且节头
    //     sh_info = 首个非局部符号下标(=局部符号数, 含下标 0 空符号)。此前只在
    //     ELF64 写者补齐, ELF32(arm/mips32)被有意留下。
    // (F) 字段顺序: Elf32_Sym 与 Elf64_Sym 的字段排布**不同** ——
    //     ELF32: st_name(4) st_value(4) st_size(4) st_info(1) st_other(1) st_shndx(2);
    //     ELF64: st_name(4) st_info(1) st_other(1) st_shndx(2) st_value(8) st_size(8)。
    //     本函数此前按 ELF64 顺序落地, 于是下标 0 全零空符号“碰巧”正确, 真符号却被
    //     binutils 读成 st_value=st_info<<0|… 的乱码、类型/节索引全错 —— 探针里
    //     arm/mips32 的 CoreCall / Sanitizer:* 长期假阴性的真因就是这条, 不是排序。
    // 两条一起修: 只改字段顺序而不补 (C), 含 static 的 TU 仍会把 LOCAL 排在 GLOBAL
    // 之后被链接器当成可导出; 只改 (C) 不改 (F), binutils 依旧读出错乱符号。
    // 稳定排序是关键: 输入本就“局部在前”时排序是恒等变换, 符号槽号/.strtab
    // 布局/.rel.* 全不变 ⇒ 只有真正乱序的产物发生 drift。
    let mut sym_order: Vec<usize> = (0..symbols.len()).collect();
    sym_order.sort_by_key(|&i| symbols[i].bind); // STB_LOCAL(0) < STB_GLOBAL(1) < STB_WEAK(2)
    let is_identity_order = sym_order
        .iter()
        .enumerate()
        .all(|(new_i, &old_i)| new_i == old_i);
    // 空符号占下标 0, 故符号 i 的新下标 = 其在 sym_order 中的位置 + 1。
    let mut sym_index_map = vec![0u32; symbols.len()];
    for (new_i, &old_i) in sym_order.iter().enumerate() {
        sym_index_map[old_i] = (new_i + 1) as u32;
    }
    let n_locals = symbols.iter().filter(|s| s.bind == STB_LOCAL).count() as u32;
    let symtab_sh_info = n_locals + 1;

    let mut sym_name_off = vec![0u32];
    for &i in &sym_order {
        sym_name_off.push(strtab.len() as u32);
        strtab.extend_from_slice(symbols[i].name.as_bytes());
        strtab.push(0);
    }

    // ELF32 symtab: 16 bytes per entry。下标 0 空符号全零, 与端序无关。
    let mut symtab = Vec::with_capacity((symbols.len() + 1) * 16);
    symtab.extend_from_slice(&[0u8; 16]);
    for (slot, &i) in sym_order.iter().enumerate() {
        let sym = &symbols[i];
        // 字段顺序严格按 Elf32_Sym (见上方 (F) 注释), 不可复用 ELF64 写者的排布。
        symtab.extend_from_slice(&ew_u32(sym_name_off[slot + 1])); // st_name
        symtab.extend_from_slice(&ew_u32(sym.value as u32)); // st_value
        symtab.extend_from_slice(&ew_u32(sym.size as u32)); // st_size
        symtab.push((sym.bind << 4) | (sym.ty & 0x0f)); // st_info
        symtab.push(sym.visibility); // st_other
        symtab.extend_from_slice(&ew_u16(sym.section)); // st_shndx
    }

    // 符号下标是 .rel.* 里 r_info 的高位, 排序后必须同步重映射, 否则重定位会
    // 指向另一个符号。偏移/类型不变 ⇒ drift 面严格限于"符号槽号"这一种信息。
    let remap_sym_index = |idx: u32| -> u32 {
        if is_identity_order {
            idx
        } else {
            sym_index_map.get(idx as usize).copied().unwrap_or(idx)
        }
    };

    // ELF32 Rel: 8 bytes per entry (no addend); r_info = (sym<<8)|type
    let mut rel_text = Vec::new();
    for rel in relocations {
        rel_text.extend_from_slice(&ew_u32(rel.offset as u32));
        let info = (remap_sym_index(rel.sym_index) << 8) | rel.rel_type;
        rel_text.extend_from_slice(&ew_u32(info));
    }
    let mut rel_rodata = Vec::new();
    for rel in rodata_relocations {
        rel_rodata.extend_from_slice(&ew_u32(rel.offset as u32));
        let info = (remap_sym_index(rel.sym_index) << 8) | rel.rel_type;
        rel_rodata.extend_from_slice(&ew_u32(info));
    }

    let header_size = 52usize;
    let text_off = header_size;
    let rodata_off = align_up(text_off + text.len(), 4);
    let mut cursor = if rodata.is_empty() {
        rodata_off
    } else {
        rodata_off + rodata.len()
    };
    let symtab_off = align_up(cursor, 4);
    cursor = symtab_off + symtab.len();
    let strtab_off = cursor;
    cursor = strtab_off + strtab.len();
    let shstrtab_off = cursor;
    cursor = shstrtab_off + shstr.len();
    let rel_text_off = align_up(cursor, 4);
    cursor = rel_text_off + rel_text.len();
    let rel_rodata_off = if rel_rodata.is_empty() {
        cursor
    } else {
        let off = align_up(cursor, 4);
        cursor = off + rel_rodata.len();
        off
    };
    let mut extra_layout: Vec<(u32, u64, &ElfSection)> = Vec::new();
    for sec in extra_sections {
        let off = align_up(cursor, sec.align.max(1) as usize);
        let name = extra_names[extra_layout.len()];
        extra_layout.push((name, off as u64, sec));
        cursor = off + sec.data.len();
    }
    let shoff = align_up(cursor, 4);

    let n_sections = 1
        + 1
        + if rodata.is_empty() { 0 } else { 1 }
        + 3
        + 1
        + if rel_rodata.is_empty() { 0 } else { 1 }
        + extra_sections.len()
        + 1; // .note.GNU-stack

    let symtab_idx = if rodata.is_empty() { 2u32 } else { 3 };
    let strtab_idx = symtab_idx + 1;
    let shstrtab_idx = strtab_idx + 1;

    let mut out = Vec::with_capacity(shoff + n_sections * 40);
    // ELF32 header (52 bytes)
    out.extend_from_slice(&ELFMAG);
    out.push(ELFCLASS32);
    out.push(ei_data);
    out.push(EV_CURRENT);
    out.push(0); // ei_osabi
    out.extend_from_slice(&[0u8; 8]); // ei_pad
    out.extend_from_slice(&ew_u16(ET_REL));
    out.extend_from_slice(&ew_u16(e_machine));
    out.extend_from_slice(&ew_u32(1)); // e_version
    out.extend_from_slice(&ew_u32(0)); // e_entry
    out.extend_from_slice(&ew_u32(0)); // e_phoff
    out.extend_from_slice(&ew_u32(shoff as u32)); // e_shoff
    out.extend_from_slice(&ew_u32(0)); // e_flags
    out.extend_from_slice(&ew_u16(52)); // e_ehsize
    out.extend_from_slice(&ew_u16(0)); // e_phentsize
    out.extend_from_slice(&ew_u16(0)); // e_phnum
    out.extend_from_slice(&ew_u16(40)); // e_shentsize
    out.extend_from_slice(&ew_u16(n_sections as u16)); // e_shnum
    out.extend_from_slice(&ew_u16(shstrtab_idx as u16)); // e_shstrndx

    pad_to(&mut out, text_off);
    out.extend_from_slice(text);
    if !rodata.is_empty() {
        pad_to(&mut out, rodata_off);
        out.extend_from_slice(rodata);
    }
    pad_to(&mut out, symtab_off);
    out.extend_from_slice(&symtab);
    pad_to(&mut out, strtab_off);
    out.extend_from_slice(&strtab);
    pad_to(&mut out, shstrtab_off);
    out.extend_from_slice(&shstr);
    pad_to(&mut out, rel_text_off);
    out.extend_from_slice(&rel_text);
    if !rel_rodata.is_empty() {
        pad_to(&mut out, rel_rodata_off);
        out.extend_from_slice(&rel_rodata);
    }
    for (_, off, sec) in &extra_layout {
        pad_to(&mut out, *off as usize);
        out.extend_from_slice(&sec.data);
    }
    pad_to(&mut out, shoff);

    let rel_text_idx = shstrtab_idx + 1;
    let rodata_idx = if rodata.is_empty() { 0 } else { 2 };
    let _rel_rodata_idx = if rel_rodata.is_empty() { 0 } else { rel_text_idx + 1 };

    // Section headers (40 bytes each for ELF32)
    write_section_header32(&mut out, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, is_be);
    write_section_header32(
        &mut out,
        text_name,
        SHT_PROGBITS,
        SHF_ALLOC | SHF_EXECINSTR,
        0,
        text_off as u32,
        text.len() as u32,
        0,
        0,
        4,
        0,
        is_be,
    );
    if !rodata.is_empty() {
        write_section_header32(
            &mut out,
            rodata_name,
            SHT_PROGBITS,
            SHF_ALLOC,
            0,
            rodata_off as u32,
            rodata.len() as u32,
            0,
            0,
            4,
            0,
            is_be,
        );
    }
    write_section_header32(
        &mut out,
        symtab_name,
        SHT_SYMTAB,
        0,
        0,
        symtab_off as u32,
        symtab.len() as u32,
        strtab_idx,
        symtab_sh_info,
        4,
        16,
        is_be,
    );
    write_section_header32(
        &mut out,
        strtab_name,
        SHT_STRTAB,
        0,
        0,
        strtab_off as u32,
        strtab.len() as u32,
        0,
        0,
        1,
        0,
        is_be,
    );
    write_section_header32(
        &mut out,
        shstrtab_name,
        SHT_STRTAB,
        0,
        0,
        shstrtab_off as u32,
        shstr.len() as u32,
        0,
        0,
        1,
        0,
        is_be,
    );
    write_section_header32(
        &mut out,
        rel_text_name,
        SHT_REL,
        SHF_INFO_LINK,
        0,
        rel_text_off as u32,
        rel_text.len() as u32,
        symtab_idx,
        1,
        4,
        8,
        is_be,
    );
    if !rel_rodata.is_empty() {
        write_section_header32(
            &mut out,
            rel_rodata_name,
            SHT_REL,
            SHF_INFO_LINK,
            0,
            rel_rodata_off as u32,
            rel_rodata.len() as u32,
            symtab_idx,
            rodata_idx as u32,
            4,
            8,
            is_be,
        );
    }
    for (name, off, sec) in &extra_layout {
        write_section_header32(
            &mut out,
            *name,
            sec.ty,
            sec.flags,
            0,
            *off as u32,
            sec.data.len() as u32,
            0,
            0,
            sec.align.max(1) as u32,
            0,
            is_be,
        );
    }
    // [.note.GNU-stack] —— 零内容/零标志，字段与 GAS 同形。
    write_section_header32(
        &mut out,
        note_stack_name,
        SHT_PROGBITS,
        0,
        0,
        (shstrtab_off + shstr.len()) as u32,
        0,
        0,
        0,
        1,
        0,
        is_be,
    );
    out
}

/// MIPS32 ET_REL .o (ELF32, big-endian)
pub fn build_elf32_mips(
    text: &[u8],
    rodata: &[u8],
    symbols: &[ElfSym],
    relocations: &[ElfRela],
    rodata_relocations: &[ElfRela],
    extra_sections: &[ElfSection],
) -> Vec<u8> {
    build_elf32_rel_generic(
        EM_MIPS,
        ELFDATA2MSB,
        text,
        rodata,
        symbols,
        relocations,
        rodata_relocations,
        extra_sections,
    )
}

/// ARM ET_REL .o (ELF32, little-endian)
pub fn build_elf32_arm(
    text: &[u8],
    rodata: &[u8],
    symbols: &[ElfSym],
    relocations: &[ElfRela],
    rodata_relocations: &[ElfRela],
    extra_sections: &[ElfSection],
) -> Vec<u8> {
    build_elf32_rel_generic(
        EM_ARM,
        ELFDATA2LSB,
        text,
        rodata,
        symbols,
        relocations,
        rodata_relocations,
        extra_sections,
    )
}

/// i386 ET_REL .o (ELF32, little-endian) —— `-m16` 的对象层。
///
/// 头部：`ELFCLASS32` / `ELFDATA2LSB` / `ET_REL` / `EM_386=3` / `e_flags=0`；
/// 重定位：`SHT_REL`（`Elf32_Rel`，加数写在被修补字段里），因此 `readelf -r`
/// 只会看到 `REL` 而不是 `RELA`，与 `ld -m elf_i386` 的期望一致。
pub fn build_elf32_i386(
    text: &[u8],
    rodata: &[u8],
    symbols: &[ElfSym],
    relocations: &[ElfRela],
    rodata_relocations: &[ElfRela],
    extra_sections: &[ElfSection],
) -> Vec<u8> {
    build_elf32_rel_generic(
        EM_386,
        ELFDATA2LSB,
        text,
        rodata,
        symbols,
        relocations,
        rodata_relocations,
        extra_sections,
    )
}

/// 一个任意 ELF32 节（`-m16` 后端用）：内容 + 类型/标志/对齐 + 本节的 REL 重定位。
///
/// 与 [`ElfSection`] 的区别是它带 `relocs`（`.rel.<name>` 的数据源）和
/// `size`（`SHT_NOBITS` 的 `.bss` 只有长度没有文件内容）。节下标由它在
/// 切片里的位置决定（1-based），调用方（符号表的 `st_shndx`）必须按同一顺序编号。
#[derive(Clone, Debug)]
pub struct RelSection {
    pub name: String,
    pub data: Vec<u8>,
    pub ty: u32,
    pub flags: u32,
    pub align: u64,
    /// `SHT_NOBITS` 的逻辑长度（其余类型忽略，取 `data.len()`）。
    pub size: u64,
    pub relocs: Vec<ElfRela>,
}

/// 通用 ELF32 ET_REL 写者：任意节集合 + 每节可选的 `SHT_REL`。
///
/// 与 [`build_elf32_rel_generic`] 的分工：后者是 arm/mips 的固定形状
/// （`.text/.rodata + extra`），本函数是 `-m16` 需要的完整模型 ——
/// `.text/.rodata/.data/.bss/自定义节` 一视同仁，`.bss` 可以是 `SHT_NOBITS`，
/// 自定义节也能带 `.rel.<name>`（`.videocards` 里的函数指针/字符串指针）。
/// 符号表仍按「局部在前」稳定排序并同步重映射 `r_info`。
pub fn build_elf32_rel_sections(
    e_machine: u16,
    sections: &[RelSection],
    symbols: &[ElfSym],
) -> Vec<u8> {
    let ew_u16 = |v: u16| v.to_le_bytes();
    let ew_u32 = |v: u32| v.to_le_bytes();
    let mut shstr = vec![0u8];
    let mut strtab = vec![0u8];
    let sec_name_off = |buf: &mut Vec<u8>, name: &str| -> u32 {
        let off = buf.len() as u32;
        buf.extend_from_slice(name.as_bytes());
        buf.push(0);
        off
    };
    let sec_names: Vec<u32> = sections
        .iter()
        .map(|s| sec_name_off(&mut shstr, &s.name))
        .collect();
    let rel_names: Vec<Option<u32>> = sections
        .iter()
        .map(|s| {
            if s.relocs.is_empty() {
                None
            } else {
                Some(sec_name_off(&mut shstr, &format!(".rel{}", s.name)))
            }
        })
        .collect();
    let symtab_name = sec_name_off(&mut shstr, ".symtab");
    let strtab_name = sec_name_off(&mut shstr, ".strtab");
    let shstrtab_name = sec_name_off(&mut shstr, ".shstrtab");
    let note_stack_name = sec_name_off(&mut shstr, ".note.GNU-stack");

    // 符号排布：LOCAL 整体在前（与另外两个 ELF32 写者同一规则），排序后重映射
    // r_info 里的符号号。符号的 `section` 是 1-based 节下标，指向 `sections`。
    let mut sym_order: Vec<usize> = (0..symbols.len()).collect();
    sym_order.sort_by_key(|&i| symbols[i].bind);
    let is_identity_order = sym_order
        .iter()
        .enumerate()
        .all(|(new_i, &old_i)| new_i == old_i);
    let mut sym_index_map = vec![0u32; symbols.len()];
    for (new_i, &old_i) in sym_order.iter().enumerate() {
        sym_index_map[old_i] = (new_i + 1) as u32;
    }
    let n_locals = symbols.iter().filter(|s| s.bind == STB_LOCAL).count() as u32;

    let mut sym_name_off = vec![0u32];
    for &i in &sym_order {
        sym_name_off.push(strtab.len() as u32);
        strtab.extend_from_slice(symbols[i].name.as_bytes());
        strtab.push(0);
    }
    let mut symtab = Vec::with_capacity((symbols.len() + 1) * 16);
    symtab.extend_from_slice(&[0u8; 16]);
    for (slot, &i) in sym_order.iter().enumerate() {
        let sym = &symbols[i];
        symtab.extend_from_slice(&ew_u32(sym_name_off[slot + 1]));
        symtab.extend_from_slice(&ew_u32(sym.value as u32));
        symtab.extend_from_slice(&ew_u32(sym.size as u32));
        symtab.push((sym.bind << 4) | (sym.ty & 0x0f));
        symtab.push(sym.visibility);
        symtab.extend_from_slice(&ew_u16(sym.section));
    }
    let remap = |idx: u32| -> u32 {
        if is_identity_order || idx == 0 {
            idx
        } else {
            // `sym_index_map` 按**旧的 0-based 下标**索引，而 `r_info` 里存的是
            // 1-based 符号号 —— 这里必须先减 1，否则每个重定位都会指向下一个符号。
            sym_index_map
                .get((idx - 1) as usize)
                .copied()
                .unwrap_or(idx)
        }
    };
    let rel_blobs: Vec<Vec<u8>> = sections
        .iter()
        .map(|s| {
            let mut blob = Vec::with_capacity(s.relocs.len() * 8);
            for rel in &s.relocs {
                blob.extend_from_slice(&ew_u32(rel.offset as u32));
                blob.extend_from_slice(&ew_u32((remap(rel.sym_index) << 8) | rel.rel_type));
            }
            blob
        })
        .collect();

    // 布局：头 → 各节内容（NOBITS 不占文件空间）→ symtab/strtab/shstrtab → 各 .rel.
    let header_size = 52usize;
    let mut cursor = header_size;
    let mut sec_offsets = Vec::with_capacity(sections.len());
    for s in sections {
        let off = align_up(cursor, s.align.max(1) as usize);
        sec_offsets.push(off);
        if s.ty != SHT_NOBITS {
            cursor = off + s.data.len();
        }
    }
    let symtab_off = align_up(cursor, 4);
    cursor = symtab_off + symtab.len();
    let strtab_off = cursor;
    cursor = strtab_off + strtab.len();
    let shstrtab_off = cursor;
    cursor = shstrtab_off + shstr.len();
    let mut rel_offsets = Vec::with_capacity(rel_blobs.len());
    for (i, blob) in rel_blobs.iter().enumerate() {
        if rel_names[i].is_none() {
            rel_offsets.push(cursor);
            continue;
        }
        let off = align_up(cursor, 4);
        rel_offsets.push(off);
        cursor = off + blob.len();
    }
    let shoff = align_up(cursor, 4);

    let nsec = sections.len();
    let symtab_idx = (nsec + 1) as u32;
    let strtab_idx = symtab_idx + 1;
    let shstrtab_idx = strtab_idx + 1;
    let first_rel_idx = shstrtab_idx + 1;
    let n_rels = rel_names.iter().filter(|n| n.is_some()).count() as u32;
    let total_sections = 1 + nsec + 3 + n_rels as usize + 1;

    let mut out = Vec::with_capacity(shoff + total_sections * 40);
    out.extend_from_slice(&ELFMAG);
    out.push(ELFCLASS32);
    out.push(ELFDATA2LSB);
    out.push(EV_CURRENT);
    out.push(0);
    out.extend_from_slice(&[0u8; 8]);
    out.extend_from_slice(&ew_u16(ET_REL));
    out.extend_from_slice(&ew_u16(e_machine));
    out.extend_from_slice(&ew_u32(1));
    out.extend_from_slice(&ew_u32(0)); // e_entry
    out.extend_from_slice(&ew_u32(0)); // e_phoff
    out.extend_from_slice(&ew_u32(shoff as u32));
    out.extend_from_slice(&ew_u32(0)); // e_flags
    out.extend_from_slice(&ew_u16(52));
    out.extend_from_slice(&ew_u16(0));
    out.extend_from_slice(&ew_u16(0));
    out.extend_from_slice(&ew_u16(40));
    out.extend_from_slice(&ew_u16(total_sections as u16));
    out.extend_from_slice(&ew_u16(shstrtab_idx as u16));

    for (i, s) in sections.iter().enumerate() {
        if s.ty == SHT_NOBITS {
            continue;
        }
        pad_to(&mut out, sec_offsets[i]);
        out.extend_from_slice(&s.data);
    }
    pad_to(&mut out, symtab_off);
    out.extend_from_slice(&symtab);
    pad_to(&mut out, strtab_off);
    out.extend_from_slice(&strtab);
    pad_to(&mut out, shstrtab_off);
    out.extend_from_slice(&shstr);
    for (i, blob) in rel_blobs.iter().enumerate() {
        if rel_names[i].is_none() {
            continue;
        }
        pad_to(&mut out, rel_offsets[i]);
        out.extend_from_slice(blob);
    }
    pad_to(&mut out, shoff);

    // 节头表：NULL → 各节 → symtab/strtab/shstrtab → 各 .rel → .note.GNU-stack
    write_section_header32(&mut out, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, false);
    for (i, s) in sections.iter().enumerate() {
        let sh_size = if s.ty == SHT_NOBITS {
            s.size as u32
        } else {
            s.data.len() as u32
        };
        write_section_header32(
            &mut out,
            sec_names[i],
            s.ty,
            s.flags,
            0,
            sec_offsets[i] as u32,
            sh_size,
            0,
            0,
            s.align.max(1) as u32,
            0,
            false,
        );
    }
    write_section_header32(
        &mut out,
        symtab_name,
        SHT_SYMTAB,
        0,
        0,
        symtab_off as u32,
        symtab.len() as u32,
        strtab_idx,
        n_locals + 1,
        4,
        16,
        false,
    );
    write_section_header32(
        &mut out,
        strtab_name,
        SHT_STRTAB,
        0,
        0,
        strtab_off as u32,
        strtab.len() as u32,
        0,
        0,
        1,
        0,
        false,
    );
    write_section_header32(
        &mut out,
        shstrtab_name,
        SHT_STRTAB,
        0,
        0,
        shstrtab_off as u32,
        shstr.len() as u32,
        0,
        0,
        1,
        0,
        false,
    );
    let mut rel_idx = first_rel_idx;
    for (i, blob) in rel_blobs.iter().enumerate() {
        let Some(name) = rel_names[i] else {
            continue;
        };
        write_section_header32(
            &mut out,
            name,
            SHT_REL,
            SHF_INFO_LINK,
            0,
            rel_offsets[i] as u32,
            blob.len() as u32,
            symtab_idx,
            (i + 1) as u32,
            4,
            8,
            false,
        );
        rel_idx += 1;
    }
    let _ = rel_idx;
    write_section_header32(
        &mut out,
        note_stack_name,
        SHT_PROGBITS,
        0,
        0,
        (shstrtab_off + shstr.len()) as u32,
        0,
        0,
        0,
        1,
        0,
        false,
    );
    out
}

/// MIPS32 ET_EXEC (ELF32, big-endian)
pub fn build_elf32_exec_mips(code: &[u8], rodata: &[u8], entry: u32) -> Vec<u8> {
    let rodata_off = align_up(code.len(), 8);
    let mut combined = Vec::with_capacity(rodata_off + rodata.len());
    combined.extend_from_slice(code);
    pad_to(&mut combined, rodata_off);
    combined.extend_from_slice(rodata);
    let data = &combined;
    let mut out = Vec::with_capacity(data.len() + 128);
    // ELF header (52 bytes, big-endian)
    out.extend_from_slice(&ELFMAG);
    out.push(ELFCLASS32);
    out.push(ELFDATA2MSB);
    out.push(EV_CURRENT);
    out.push(0); // ei_osabi
    out.extend_from_slice(&[0u8; 8]); // ei_pad
    out.extend_from_slice(&ET_EXEC.to_be_bytes());
    out.extend_from_slice(&EM_MIPS.to_be_bytes());
    out.extend_from_slice(&1u32.to_be_bytes()); // e_version
    out.extend_from_slice(&entry.to_be_bytes()); // e_entry
    out.extend_from_slice(&52u32.to_be_bytes()); // e_phoff
    out.extend_from_slice(&0u32.to_be_bytes()); // e_shoff
    out.extend_from_slice(&0u32.to_be_bytes()); // e_flags
    out.extend_from_slice(&52u16.to_be_bytes()); // e_ehsize
    out.extend_from_slice(&32u16.to_be_bytes()); // e_phentsize
    out.extend_from_slice(&1u16.to_be_bytes()); // e_phnum
    out.extend_from_slice(&0u16.to_be_bytes()); // e_shentsize
    out.extend_from_slice(&0u16.to_be_bytes()); // e_shnum
    out.extend_from_slice(&0u16.to_be_bytes()); // e_shstrndx
                                                // Program header (32 bytes, big-endian)
    let p_vaddr: u32 = 0x400000;
    let p_filesz = (52 + 32) as u32 + data.len() as u32;
    out.extend_from_slice(&PT_LOAD.to_be_bytes());
    out.extend_from_slice(&7u32.to_be_bytes()); // p_flags (R|W|X)
    out.extend_from_slice(&0u32.to_be_bytes()); // p_offset
    out.extend_from_slice(&p_vaddr.to_be_bytes()); // p_vaddr
    out.extend_from_slice(&p_vaddr.to_be_bytes()); // p_paddr
    out.extend_from_slice(&p_filesz.to_be_bytes()); // p_filesz
    out.extend_from_slice(&p_filesz.to_be_bytes()); // p_memsz
    out.extend_from_slice(&0x1000u32.to_be_bytes()); // p_align
                                                     // Code + rodata
    out.extend_from_slice(data);
    out
}

/// ARM ET_EXEC (ELF32, little-endian)
pub fn build_elf32_exec_arm(code: &[u8], rodata: &[u8], entry: u32) -> Vec<u8> {
    let rodata_off = align_up(code.len(), 8);
    let mut combined = Vec::with_capacity(rodata_off + rodata.len());
    combined.extend_from_slice(code);
    pad_to(&mut combined, rodata_off);
    combined.extend_from_slice(rodata);
    let data = &combined;
    let mut out = Vec::with_capacity(data.len() + 128);
    // ELF header (52 bytes, little-endian)
    out.extend_from_slice(&ELFMAG);
    out.push(ELFCLASS32);
    out.push(ELFDATA2LSB);
    out.push(EV_CURRENT);
    out.push(0); // ei_osabi
    out.extend_from_slice(&[0u8; 8]); // ei_pad
    out.extend_from_slice(&ET_EXEC.to_le_bytes());
    out.extend_from_slice(&EM_ARM.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes()); // e_version
    out.extend_from_slice(&entry.to_le_bytes()); // e_entry
    out.extend_from_slice(&52u32.to_le_bytes()); // e_phoff
    out.extend_from_slice(&0u32.to_le_bytes()); // e_shoff
    out.extend_from_slice(&0u32.to_le_bytes()); // e_flags
    out.extend_from_slice(&52u16.to_le_bytes()); // e_ehsize
    out.extend_from_slice(&32u16.to_le_bytes()); // e_phentsize
    out.extend_from_slice(&1u16.to_le_bytes()); // e_phnum
    out.extend_from_slice(&0u16.to_le_bytes()); // e_shentsize
    out.extend_from_slice(&0u16.to_le_bytes()); // e_shnum
    out.extend_from_slice(&0u16.to_le_bytes()); // e_shstrndx
                                                // Program header (32 bytes, little-endian)
    let p_vaddr: u32 = 0x400000;
    let p_filesz = (52 + 32) as u32 + data.len() as u32;
    out.extend_from_slice(&PT_LOAD.to_le_bytes());
    out.extend_from_slice(&7u32.to_le_bytes()); // p_flags (R|W|X)
    out.extend_from_slice(&0u32.to_le_bytes()); // p_offset
    out.extend_from_slice(&p_vaddr.to_le_bytes()); // p_vaddr
    out.extend_from_slice(&p_vaddr.to_le_bytes()); // p_paddr
    out.extend_from_slice(&p_filesz.to_le_bytes()); // p_filesz
    out.extend_from_slice(&p_filesz.to_le_bytes()); // p_memsz
    out.extend_from_slice(&0x1000u32.to_le_bytes()); // p_align
                                                     // Code + rodata
    out.extend_from_slice(data);
    out
}

/// ELF32 section header (40 bytes), endianness-aware
fn write_section_header32(
    out: &mut Vec<u8>,
    sh_name: u32,
    sh_type: u32,
    sh_flags: u32,
    sh_addr: u32,
    sh_offset: u32,
    sh_size: u32,
    sh_link: u32,
    sh_info: u32,
    sh_addralign: u32,
    sh_entsize: u32,
    is_be: bool,
) {
    macro_rules! ew {
        ($v:expr, $n:literal) => {
            if is_be {
                out.extend_from_slice(&$v.to_be_bytes())
            } else {
                out.extend_from_slice(&$v.to_le_bytes())
            }
        };
    }
    ew!(sh_name, 4); // 4
    ew!(sh_type, 4); // 4
    ew!(sh_flags, 4); // 4
    ew!(sh_addr, 4); // 4
    ew!(sh_offset, 4); // 4
    ew!(sh_size, 4); // 4
    ew!(sh_link, 4); // 4
    ew!(sh_info, 4); // 4
    ew!(sh_addralign, 4); // 4
    ew!(sh_entsize, 4); // 4
                        // Total: 40 bytes
}
