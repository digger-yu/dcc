// src/codegen/x86_16/inventory.rs —— W52（D6）boot 汇编清单。
//
// 口径：`arch/x86/boot` 下所有会被 `-m16` 触及的汇编入口，来源分两类。
//
// 1. `.S` 汇编源文件（4 个）：`bioscall.S`、`copy.S`、`header.S`、`pmjump.S`。
//    dcc 对 `.S` 的降级是**显式的**：`driver.rs::run_assembler_driver` 先做 C
//    预处理，再把结果交给 host `as --32`（GAS 没有 `-m16`，16 位宽度来自源文件
//    里的 `.code16/.code16gcc`，`-m16` 只负责让输出是 ELF32）。这条路径不经过
//    本后端的内联汇编编码器，因此不存在"静默透传 dcc 编不出的助记符"问题。
//    W53 实测：4/4 的 alloc 节字节与 `gcc -m16 -c` 完全相同。
//    `arch/x86/boot/compressed/*.S` 属于 W54 的 `-m$(BITS)`（本机 `-m64`），
//    不在 `-m16` 清单内。
//
// 2. C / 头文件里的内联 asm（下表）：清单由 `gcc -m16 -E` 预处理 boot 的 20 个
//    setup-y TU 后抽取，并与 dcc 实际编译结果交叉验证。每一条要么有编码字节，
//    要么有明确降级；编码器遇到未知助记符一律 E0361，绝不透传 GAS。
//
// 表中 `Bytes` 是固定的核心字节（前缀 + opcode）；ModRM/disp 由操作数决定时
// 标成 `Operand`，对应的测试断言"前缀 + opcode"这段固定窗口。
// 表里引用的测试都在 `x86_16::tests` 中真实执行，不是注释性清单。

/// 单条清单条目的处理方式。
#[derive(Clone, Copy, Debug)]
pub enum Encoding {
    /// 固定字节（含 ModRM 也由测试锁定）。
    Bytes(&'static [u8]),
    /// 前缀/opcode 固定，ModRM/disp 由分配到的寄存器与内存操作数决定。
    Operand(&'static str),
    /// 明确降级：交给 host `as --32`（仅 `.S`）。
    Delegated(&'static str),
    /// 明确降级：16 位模式不可编码，实例化即 E0361。
    HardError(&'static str),
}

/// 一条汇编入口。
pub struct Entry {
    /// 汇编模板（`.S` 条目则是文件名）。
    pub template: &'static str,
    /// 出处（文件:行，或 Makefile 变量）。
    pub origin: &'static str,
    pub encoding: Encoding,
    /// 锁定它的测试名（`x86_16::tests` 内）。
    pub test: &'static str,
}

const VIDEO_ES_FILL: &[u8] = &[
    0x06, // pushw %es
    0x8e, 0xc3, // movw %bx,%es（%2 的约束 "bdS" 选中 ebx）
    0xd1, 0xe9, // shrw %cx（移 1 位）
    0x73, 0x01, // jnc 1f（跳过 stosw）
    0xab, // stosw
    0x66, 0xf3, 0xab, // rep stosl
    0x07, // popw %es
];

/// boot 的 `.S` 入口：整文件交给 host 汇编器。
pub const BOOT_ASM_FILES: &[Entry] = &[
    Entry {
        template: "arch/x86/boot/bioscall.S",
        origin: "arch/x86/boot/Makefile:23 setup-y",
        encoding: Encoding::Delegated(
            "dcc driver -> as --32；W53 实测 alloc 节字节与 gcc -m16 -c 相同",
        ),
        test: "boot_s_files_delegate_to_host_assembler",
    },
    Entry {
        template: "arch/x86/boot/copy.S",
        origin: "arch/x86/boot/Makefile:23 setup-y",
        encoding: Encoding::Delegated("dcc driver -> as --32；`rep movsl` 等由 GAS 编码"),
        test: "boot_s_files_delegate_to_host_assembler",
    },
    Entry {
        template: "arch/x86/boot/header.S",
        origin: "arch/x86/boot/Makefile:25 setup-y",
        encoding: Encoding::Delegated("dcc driver -> as --32；`.code16` 由源文件给出"),
        test: "boot_s_files_delegate_to_host_assembler",
    },
    Entry {
        template: "arch/x86/boot/pmjump.S",
        origin: "arch/x86/boot/Makefile:25 setup-y",
        encoding: Encoding::Delegated(
            "dcc driver -> as --32；W53 实测 alloc 节字节与 gcc -m16 -c 相同",
        ),
        test: "boot_s_files_delegate_to_host_assembler",
    },
];

/// boot 的 C/头文件内联 asm 清单（按预处理后实际出现的模板整理）。
pub const BOOT_INLINE_ASM: &[Entry] = &[
    // ---- 空模板（absolute_pointer） ----
    Entry {
        template: "\"\"（absolute_pointer 的空模板）",
        origin: "asm/asm.h: absolute_pointer",
        encoding: Encoding::Operand("空模板：只搬输入/输出，不发指令"),
        test: "empty_asm_template_compiles",
    },
    // ---- CPU / 标志 ----
    Entry {
        template: "pause",
        origin: "arch/x86/boot/boot.h:37 cpu_relax",
        encoding: Encoding::Bytes(&[0xf3, 0x90]),
        test: "boot_asm_pause_golden",
    },
    Entry {
        template: "cpuid",
        origin: "arch/x86/boot/cpuflags.c:60, cpucheck.c:167",
        encoding: Encoding::Bytes(&[0x0f, 0xa2]),
        test: "system_insns_golden",
    },
    Entry {
        template: "pushfl ... popfl",
        origin: "arch/x86/boot/cpuflags.c:41 has_eflag",
        encoding: Encoding::Operand("66 9C / 66 9D + 寄存器 mov/xor/push/pop"),
        test: "boot_asm_eflag_sequence_golden",
    },
    Entry {
        template: "mov %%cr0,%0",
        origin: "arch/x86/boot/cpuflags.c:19",
        encoding: Encoding::Operand("0F 20 /r"),
        test: "cr0_moves_golden",
    },
    Entry {
        template: "mov %0,%%cr0",
        origin: "arch/x86/boot/cpuflags.c:22",
        encoding: Encoding::Operand("0F 22 /r"),
        test: "cr0_moves_golden",
    },
    Entry {
        template: "rdmsr",
        origin: "asm/shared/msr.h:22",
        encoding: Encoding::Bytes(&[0x0f, 0x32]),
        test: "system_insns_golden",
    },
    Entry {
        template: "wrmsr",
        origin: "asm/shared/msr.h:27",
        encoding: Encoding::Bytes(&[0x0f, 0x30]),
        test: "system_insns_golden",
    },
    Entry {
        template: "cli",
        origin: "arch/x86/boot/pm.c:28",
        encoding: Encoding::Bytes(&[0xfa]),
        test: "boot_asm_cli_golden",
    },
    // ---- x87 ----
    Entry {
        template: "fninit ; fnstsw %0 ; fnstcw %1",
        origin: "arch/x86/boot/cpuflags.c:25",
        encoding: Encoding::Bytes(&[0xdb, 0xe3]), // fninit；两条 store 见 Operand 行
        test: "system_insns_golden",
    },
    Entry {
        template: "fnstsw %0",
        origin: "arch/x86/boot/cpuflags.c:25",
        encoding: Encoding::Operand("67 DD /3（m16）"),
        test: "system_insns_golden",
    },
    Entry {
        template: "fnstcw %0",
        origin: "arch/x86/boot/cpuflags.c:25",
        encoding: Encoding::Operand("67 D9 /7（m16）"),
        test: "system_insns_golden",
    },
    // ---- 段寄存器 ----
    Entry {
        template: "movw %%ds,%0",
        origin: "arch/x86/boot/boot.h:50 ds()",
        encoding: Encoding::Bytes(&[0x8c, 0xd8]),
        test: "boot_asm_seg_register_moves_golden",
    },
    Entry {
        template: "movw %0,%%fs",
        origin: "arch/x86/boot/boot.h:56 set_fs",
        encoding: Encoding::Bytes(&[0x8e, 0xe0]),
        test: "boot_asm_seg_register_moves_golden",
    },
    Entry {
        template: "movw %%fs,%0",
        origin: "arch/x86/boot/boot.h:61 fs()",
        encoding: Encoding::Bytes(&[0x8c, 0xe0]),
        test: "boot_asm_seg_register_moves_golden",
    },
    Entry {
        template: "movw %0,%%gs",
        origin: "arch/x86/boot/boot.h:67 set_gs",
        encoding: Encoding::Bytes(&[0x8e, 0xe8]),
        test: "boot_asm_seg_register_moves_golden",
    },
    Entry {
        template: "movw %%gs,%0",
        origin: "arch/x86/boot/boot.h:72 gs()",
        encoding: Encoding::Bytes(&[0x8c, 0xe8]),
        test: "boot_asm_seg_register_moves_golden",
    },
    // ---- %fs / %gs 覆盖的内存访问 ----
    Entry {
        template: "movb %%fs:%1,%0",
        origin: "arch/x86/boot/boot.h:82 rdfs8",
        encoding: Encoding::Operand("64 67 8A /r"),
        test: "boot_asm_fs_gs_byte_moves_use_segment_prefix",
    },
    Entry {
        template: "movw %%fs:%1,%0",
        origin: "arch/x86/boot/boot.h:89 rdfs16",
        encoding: Encoding::Operand("64 67 8B /r"),
        test: "boot_asm_fs_gs_byte_moves_use_segment_prefix",
    },
    Entry {
        template: "movl %%fs:%1,%0",
        origin: "arch/x86/boot/boot.h:96 rdfs32",
        encoding: Encoding::Operand("64 67 66 8B /r"),
        test: "boot_asm_fs_gs_byte_moves_use_segment_prefix",
    },
    Entry {
        template: "movb %1,%%fs:%0",
        origin: "arch/x86/boot/boot.h:103 wrfs8",
        encoding: Encoding::Operand("64 67 88 /r"),
        test: "boot_asm_fs_gs_byte_moves_use_segment_prefix",
    },
    Entry {
        template: "movw %1,%%fs:%0",
        origin: "arch/x86/boot/boot.h:108 wrfs16",
        encoding: Encoding::Operand("64 67 89 /r"),
        test: "boot_asm_fs_gs_byte_moves_use_segment_prefix",
    },
    Entry {
        template: "movl %1,%%fs:%0",
        origin: "arch/x86/boot/boot.h:113 wrfs32",
        encoding: Encoding::Operand("64 67 66 89 /r"),
        test: "boot_asm_fs_gs_byte_moves_use_segment_prefix",
    },
    Entry {
        template: "movb %%gs:%1,%0",
        origin: "arch/x86/boot/boot.h:120 rdgs8",
        encoding: Encoding::Operand("65 67 8A /r"),
        test: "boot_asm_fs_gs_byte_moves_use_segment_prefix",
    },
    Entry {
        template: "movw %%gs:%1,%0",
        origin: "arch/x86/boot/boot.h:127 rdgs16",
        encoding: Encoding::Operand("65 67 8B /r"),
        test: "boot_asm_fs_gs_byte_moves_use_segment_prefix",
    },
    Entry {
        template: "movl %%gs:%1,%0",
        origin: "arch/x86/boot/boot.h:134 rdgs32",
        encoding: Encoding::Operand("65 67 66 8B /r"),
        test: "boot_asm_fs_gs_byte_moves_use_segment_prefix",
    },
    Entry {
        template: "movb %1,%%gs:%0",
        origin: "arch/x86/boot/boot.h:141 wrgs8",
        encoding: Encoding::Operand("65 67 88 /r"),
        test: "boot_asm_fs_gs_byte_moves_use_segment_prefix",
    },
    Entry {
        template: "movw %1,%%gs:%0",
        origin: "arch/x86/boot/boot.h:146 wrgs16",
        encoding: Encoding::Operand("65 67 89 /r"),
        test: "boot_asm_fs_gs_byte_moves_use_segment_prefix",
    },
    Entry {
        template: "movl %1,%%gs:%0",
        origin: "arch/x86/boot/boot.h:151 wrgs32",
        encoding: Encoding::Operand("65 67 66 89 /r"),
        test: "boot_asm_fs_gs_byte_moves_use_segment_prefix",
    },
    // ---- 重复字符串 ----
    Entry {
        template: "repe cmpsb",
        origin: "arch/x86/boot/string.c:35 memcmp",
        encoding: Encoding::Bytes(&[0xf3, 0xa6]),
        test: "boot_asm_repe_cmpsb_golden",
    },
    Entry {
        template: "fs repe cmpsb",
        origin: "arch/x86/boot/boot.h:158 memcmp_fs",
        encoding: Encoding::Bytes(&[0x64, 0xf3, 0xa6]),
        test: "boot_asm_repe_cmpsb_golden",
    },
    Entry {
        template: "gs repe cmpsb",
        origin: "arch/x86/boot/boot.h:165 memcmp_gs",
        encoding: Encoding::Bytes(&[0x65, 0xf3, 0xa6]),
        test: "boot_asm_repe_cmpsb_golden",
    },
    Entry {
        template: "rep stosl",
        origin: "arch/x86/boot/video.c:295",
        encoding: Encoding::Bytes(&[0x66, 0xf3, 0xab]),
        test: "boot_asm_video_es_fill_sequence_golden",
    },
    Entry {
        template: "rep stosw",
        origin: "已知清单（copy.S 用 GAS；内联形态已建表）",
        encoding: Encoding::Bytes(&[0xf3, 0xab]),
        test: "boot_asm_rep_string_ops_golden",
    },
    Entry {
        template: "rep movsl",
        origin: "已知清单（copy.S 用 GAS；内联形态已建表）",
        encoding: Encoding::Bytes(&[0x66, 0xf3, 0xa5]),
        test: "boot_asm_rep_string_ops_golden",
    },
    Entry {
        template: "stosw",
        origin: "arch/x86/boot/video.c:294",
        encoding: Encoding::Bytes(&[0xab]),
        test: "boot_asm_video_es_fill_sequence_golden",
    },
    // ---- 位操作 ----
    Entry {
        template: "btl %2,%1",
        origin: "arch/x86/boot/bitops.h:30",
        encoding: Encoding::Operand("67 66 0F A3 /r（内存基址，可变位号）"),
        test: "boot_asm_bitops_golden",
    },
    Entry {
        template: "btsl %1,%0",
        origin: "arch/x86/boot/bitops.h:41",
        encoding: Encoding::Operand("67 66 0F AB /r（内存基址，可变位号）"),
        test: "boot_asm_bitops_golden",
    },
    // ---- 端口 I/O ----
    Entry {
        template: "outb/outw/outl %.., %..",
        origin: "asm/shared/io.h:10 BUILDIO",
        encoding: Encoding::Operand("E6/E7 + 66 E7（imm8 端口）；EE/EF + 66 EF（DX）"),
        test: "boot_asm_port_io_golden",
    },
    Entry {
        template: "inb/inw/inl %.., %..",
        origin: "asm/shared/io.h:17 BUILDIO",
        encoding: Encoding::Operand("E4/E5 + 66 E5（imm8 端口）；EC/ED + 66 ED（DX）"),
        test: "boot_asm_port_io_golden",
    },
    // ---- 描述符表 / far call ----
    Entry {
        template: "lgdtl %0",
        origin: "arch/x86/boot/pm.c:88",
        encoding: Encoding::Bytes(&[0x67, 0x66, 0x0f, 0x01, 0x13]),
        test: "descriptor_and_far_call_golden",
    },
    Entry {
        template: "lidtl %0",
        origin: "arch/x86/boot/pm.c:97",
        encoding: Encoding::Bytes(&[0x67, 0x66, 0x0f, 0x01, 0x1b]),
        test: "descriptor_and_far_call_golden",
    },
    Entry {
        template: "lcallw *%0",
        origin: "arch/x86/boot/pm.c:24",
        encoding: Encoding::Bytes(&[0x67, 0xff, 0x1b]),
        test: "descriptor_and_far_call_golden",
    },
    // ---- 除法 ----
    Entry {
        template: "divl %2",
        origin: "arch/x86/boot/string.c:207",
        encoding: Encoding::Operand("67 66 F7 /6（mem）或 66 F7 /6（reg）"),
        test: "boot_asm_divl_golden",
    },
    // ---- video.c 的 ES 填充序列 ----
    Entry {
        template: "pushw %es ; movw %2,%es ; shrw %cx ; jnc 1f ; stosw ; 1: rep stosl ; popw %es",
        origin: "arch/x86/boot/video.c:290",
        encoding: Encoding::Bytes(VIDEO_ES_FILL),
        test: "boot_asm_video_es_fill_sequence_golden",
    },
    // ---- 数字局部标签 ----
    Entry {
        template: "jnc 1f / 1:",
        origin: "arch/x86/boot/video.c:293",
        encoding: Encoding::Bytes(&[0x73, 0x01]),
        test: "boot_asm_video_es_fill_sequence_golden",
    },
    // ---- 明确降级：可达但 16 位 boot 未实例化 ----
    Entry {
        template: "leaq %c1(%%rip), %0",
        origin: "asm/asm.h:121 rip_rel_ptr",
        encoding: Encoding::HardError(
            "RIP 相对寻址是 x86-64 专属；boot 未实例化 rip_rel_ptr，E0361",
        ),
        test: "rip_relative_leaq_is_explicit_e0361",
    },
    Entry {
        template: "bswapl %0 / xchgl %0,%1",
        origin: "asm/alternative.h ALT 宏（boot 未实例化）",
        encoding: Encoding::HardError("E0361；不静默透传 GAS"),
        test: "uninstantiated_header_asm_is_hard_error",
    },
    Entry {
        template: "1:\tmovl %k0,%%fs",
        origin: "asm/segment.h:308 loadsegment（32 位路径，boot 未实例化）",
        encoding: Encoding::HardError("E0361；16 位 boot 用 boot.h 的 movw 形态"),
        test: "uninstantiated_header_asm_is_hard_error",
    },
];

/// 清单统计，供测试与报告使用。
pub fn counts() -> (usize, usize, usize, usize, usize) {
    let mut bytes = 0;
    let mut operand = 0;
    let mut delegated = 0;
    let mut hard = 0;
    let mut total = 0;
    for e in BOOT_INLINE_ASM.iter().chain(BOOT_ASM_FILES) {
        total += 1;
        match e.encoding {
            Encoding::Bytes(_) => bytes += 1,
            Encoding::Operand(_) => operand += 1,
            Encoding::Delegated(_) => delegated += 1,
            Encoding::HardError(_) => hard += 1,
        }
    }
    (total, bytes, operand, delegated, hard)
}
