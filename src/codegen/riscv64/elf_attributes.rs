// src/codegen/riscv64/elf_attributes.rs — RISC-V 专属 ELF 目标相关数据.
//
// 为什么需要这个文件: RISC-V 的 `ld` 在合并输入时会做两件 arch-specific 校验
//   1. e_flags 里的 EF_RISCV_FLOAT_ABI (bits 1..3) 与 EF_RISCV_RVC (bit 0);
//   2. `.riscv.attributes` 段 (SHT_RISCV_ATTRIBUTES) 里的 Tag_RISCV_arch ISA 串。
// dcc 原先两者都不写 (e_flags 恒为 0 ⇒ soft-float), 于是链接 lp64d sysroot 时
// 报 "can't link soft-float modules with double-float modules" +
// "failed to merge target specific data", `--target riscv64-linux-gnu` 的可执行
// 文件根本产不出来。aarch64 没有这套合并规则, 所以只有 riscv/arm 后端红。
//
// 段的字节布局是逐字段照 `riscv64-linux-gnu-gcc -c` 的真值对象抄的 (见
// `attributes_section` 注释), 并用 `readelf -A` 回读校验过。

use crate::codegen::shared::elf::{self, ComdatGroup, ElfRela, ElfSection, ElfSym};
use crate::target::Target;

// ===== EF_RISCV_* (riscv psABI / binutils include/elf/riscv.h) =====
const EF_RISCV_RVC: u32 = 0x0001;
const EF_RISCV_FLOAT_ABI: u32 = 0x0006;
const EF_RISCV_FLOAT_ABI_SOFT: u32 = 0x0000;
const EF_RISCV_FLOAT_ABI_SINGLE: u32 = 0x0002;
const EF_RISCV_FLOAT_ABI_DOUBLE: u32 = 0x0004;
const EF_RISCV_FLOAT_ABI_QUAD: u32 = 0x0006;

// Tag 编号同样取自真值对象: `04 10` = stack_align 16 字节, `05 <str>` = arch。
const TAG_RISCV_STACK_ALIGN: u8 = 4;
const TAG_RISCV_ARCH: u8 = 5;

/// ELF64 头里 e_flags 的字节偏移。
const ELF64_E_FLAGS_OFF: usize = 48;

/// 单字母扩展在 canonical ISA 串里的版本号 (`rv64i2p1_m2p0_...`)。
fn ext_version(e: char) -> &'static str {
    match e {
        'i' | 'e' => "2p1",
        'm' => "2p0",
        'a' => "2p1",
        'f' | 'd' | 'q' => "2p2",
        'c' => "2p0",
        'b' => "1p0",
        'v' => "1p0",
        _ => "0p0",
    }
}

/// psABI 规定的单字母扩展书写顺序 (基础 I/E 之后)。
const ISA_ORDER: [char; 9] = ['m', 'a', 'f', 'd', 'q', 'c', 'b', 'v', 'p'];

/// 解析 `-march=rv64gc` 这类 ISA 名, 返回 (xlen, 扩展集合)。
/// 非 rvNN 开头 (如 "generic") 返回 None, 由调用方回落到默认 ISA。
fn parse_isa(name: &str) -> Option<(u32, Vec<char>)> {
    let (xlen, rest) = if let Some(r) = name.strip_prefix("rv64") {
        (64u32, r)
    } else if let Some(r) = name.strip_prefix("rv32") {
        (32u32, r)
    } else {
        let r = name.strip_prefix("rv128")?;
        (128u32, r)
    };
    let mut exts: Vec<char> = Vec::new();
    let mut base_i = true;
    for c in rest.chars() {
        match c {
            // 'g' 是 imafd + zicsr + zifencei 的别名 (z* 这里不写, 只影响
            // 放松/原子指令的选择, 不影响 ld 校验的 float ABI / XLEN / RVC)。
            'g' => {
                exts.extend(['m', 'a', 'f', 'd']);
            },
            'e' => {
                base_i = false;
                exts.push('e');
            },
            'i' => exts.push('i'),
            '_' | '0'..='9' => {},
            c if ISA_ORDER.contains(&c) => exts.push(c),
            // 多字母扩展 (z*/zk*/...) 与未知字母: 保守丢弃, 避免写出 binutils
            // 解析不了的版本号而让合并失败。
            _ => {},
        }
    }
    if base_i && !exts.contains(&'i') {
        exts.insert(0, 'i');
    }
    Some((xlen, exts))
}

/// 目标实际可用的 ISA: 显式 -march 优先, 否则用该 triple 的 psABI 默认。
///
/// WHY 不能照抄 `Target::riscv_has_*`: 交叉编译时这些位来自
/// `cpuid::NonX86Features::detect(arch)`, 在 x86 宿主上恒为全 false。若按它生成
/// ISA 串就会得到 "rv64i" ⇒ float ABI = soft ⇒ 与 lp64d sysroot 冲突, 这正是
/// 本次链接失败的根因。riscv64/riscv32-*-linux-gnu 的默认 ISA 分别是
/// rv64imafdc/lp64d 与 rv32imafdc/ilp32d。
pub(crate) fn isa(target: &Target) -> (u32, Vec<char>) {
    if let Some(m) = target.march.as_deref() {
        if let Some(v) = parse_isa(m) {
            return v;
        }
    }
    let xlen = (target.ptr_size as u32) * 8;
    let mut exts: Vec<char> = vec!['i', 'm', 'a', 'f', 'd', 'c'];
    if target.riscv_has_b {
        exts.push('b');
    }
    if target.riscv_has_v {
        exts.push('v');
    }
    (xlen, exts)
}

/// 按 canonical 顺序排序并渲染成 `rv64i2p1_m2p0_a2p1_f2p2_d2p2_c2p0`。
pub(crate) fn arch_string(target: &Target) -> String {
    let (xlen, exts) = isa(target);
    let mut letters: Vec<char> = exts.clone();
    letters.sort_by_key(|c| {
        if *c == 'i' || *c == 'e' {
            0
        } else {
            ISA_ORDER.iter().position(|k| k == c).unwrap_or(99) + 1
        }
    });
    letters.dedup();
    let mut s = format!("rv{}", xlen);
    for (idx, c) in letters.iter().enumerate() {
        if idx > 0 {
            s.push('_');
        }
        s.push(*c);
        s.push_str(ext_version(*c));
    }
    s
}

/// e_flags: 由同一份扩展集合推导, 保证与 Tag_RISCV_arch 串自洽
/// (ld 会交叉校验两者, 不一致时报 "attribute ... conflicts with" 类错误)。
pub(crate) fn elf_flags(target: &Target) -> u32 {
    let (_, exts) = isa(target);
    let mut f = 0u32;
    if exts.contains(&'c') {
        f |= EF_RISCV_RVC;
    }
    f |= if exts.contains(&'q') {
        EF_RISCV_FLOAT_ABI_QUAD
    } else if exts.contains(&'d') {
        EF_RISCV_FLOAT_ABI_DOUBLE
    } else if exts.contains(&'f') {
        EF_RISCV_FLOAT_ABI_SINGLE
    } else {
        EF_RISCV_FLOAT_ABI_SOFT
    } & EF_RISCV_FLOAT_ABI;
    f
}

/// 组装 `.riscv.attributes` 段内容。
///
/// 布局 (逐字节对齐真值 `riscv64-linux-gnu-gcc -c` 产物):
///   'A'(0x41) | u32 = 段长-1 | "riscv\0" | u8 文件类型(1=obj) |
///   u32 = 1 + 4 + 属性区长度 | 属性区 (tag: u8, value: ULEB 或 C 字符串)
pub(crate) fn attributes_data(target: &Target) -> Vec<u8> {
    let arch = arch_string(target);
    let mut attrs: Vec<u8> = Vec::new();
    attrs.push(TAG_RISCV_STACK_ALIGN);
    attrs.push(16); // 16-bytes
    attrs.push(TAG_RISCV_ARCH);
    attrs.extend_from_slice(arch.as_bytes());
    attrs.push(0);

    let vendor = b"riscv\0";
    // 属性区之外的固定部分: u32 段长 + vendor + 文件类型 + u32 子段长
    let total = 4 + vendor.len() + 1 + 4 + attrs.len();
    let mut out = Vec::with_capacity(1 + total);
    out.push(b'A');
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(vendor);
    out.push(1); // FT_object
    out.extend_from_slice(&(5 + attrs.len() as u32).to_le_bytes());
    out.extend_from_slice(&attrs);
    out
}

pub(crate) fn attributes_section(target: &Target) -> ElfSection {
    ElfSection {
        name: ".riscv.attributes".to_string(),
        data: attributes_data(target),
        ty: elf::SHT_RISCV_ATTRIBUTES,
        // 真值段无 SHF_ALLOC (链接期即被消化), 对齐 1。
        flags: 0,
        align: 1,
        group_name: None,
    }
}

/// 覆写 ET_REL 头的 e_flags。
///
/// WHY 用"事后补写"而不是给共享写者加参数: `build_elf_rel_generic` 同时服务
/// x86_64/aarch64/riscv64/mips64, 改它的签名或内部结构会波及这些后端; 而
/// e_flags 只有 RISC-V/MIPS/ARM 这类 arch 才需要非零值。这里只动 RISC-V 自己
/// 的产物路径。
pub(crate) fn patch_elf_flags(out: &mut [u8], flags: u32) {
    if out.len() < ELF64_E_FLAGS_OFF + 4 {
        return;
    }
    // 只在本后端自己生成的 ELF64 LSB ET_REL 上工作。
    if out[..4] != elf::ELFMAG || out[4] != elf::ELFCLASS64 {
        return;
    }
    out[ELF64_E_FLAGS_OFF..ELF64_E_FLAGS_OFF + 4].copy_from_slice(&flags.to_le_bytes());
}

/// RISC-V ET_REL 一步产出: 追加 `.riscv.attributes` + 写 e_flags。
pub(crate) fn build_rel_object(
    text: &[u8],
    rodata: &[u8],
    symbols: &[ElfSym],
    relocations: &[ElfRela],
    rodata_relocations: &[ElfRela],
    extra_sections: &[ElfSection],
    comdat_groups: &[ComdatGroup],
    target: &Target,
) -> Vec<u8> {
    build_rel_object_rw(
        text,
        rodata,
        &elf::ElfRwData::EMPTY,
        symbols,
        relocations,
        rodata_relocations,
        extra_sections,
        comdat_groups,
        target,
    )
}

/// 同上，但带 `.data` / `.bss` / `.rela.data`（全局对象的可写数据）。
pub(crate) fn build_rel_object_rw(
    text: &[u8],
    rodata: &[u8],
    rw: &elf::ElfRwData<'_>,
    symbols: &[ElfSym],
    relocations: &[ElfRela],
    rodata_relocations: &[ElfRela],
    extra_sections: &[ElfSection],
    comdat_groups: &[ComdatGroup],
    target: &Target,
) -> Vec<u8> {
    let mut secs: Vec<ElfSection> = extra_sections.to_vec();
    secs.push(attributes_section(target));
    let mut out = elf::build_elf_rel_riscv64_rw(
        text,
        rodata,
        rw,
        symbols,
        relocations,
        rodata_relocations,
        &secs,
        comdat_groups,
    );
    patch_elf_flags(&mut out, elf_flags(target));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::TargetTriple;

    fn rv_target(triple: &str) -> Target {
        Target::resolve(&TargetTriple::parse(triple).expect("triple"))
    }

    #[test]
    fn default_riscv64_arch_string_has_double_float() {
        let target = rv_target("riscv64-linux-gnu");
        let s = arch_string(&target);
        assert!(s.starts_with("rv64i2p1"), "got {s}");
        assert!(s.contains("_m2p0_a2p1_f2p2_d2p2_c2p0"), "got {s}");
        // lp64d 的硬要求: e_flags 必须是 double-float ABI (+RVC)。
        assert_eq!(elf_flags(&target), EF_RISCV_RVC | EF_RISCV_FLOAT_ABI_DOUBLE);
    }

    #[test]
    fn explicit_march_drives_arch_and_flags() {
        let mut target = rv_target("riscv64-linux-gnu");
        target.apply_march("rv64im");
        assert_eq!(arch_string(&target), "rv64i2p1_m2p0");
        assert_eq!(elf_flags(&target), EF_RISCV_FLOAT_ABI_SOFT);

        let mut target2 = rv_target("riscv64-linux-gnu");
        target2.apply_march("rv64gc");
        assert_eq!(arch_string(&target2), "rv64i2p1_m2p0_a2p1_f2p2_d2p2_c2p0");
        assert_eq!(elf_flags(&target2), EF_RISCV_RVC | EF_RISCV_FLOAT_ABI_DOUBLE);
    }

    #[test]
    fn attributes_section_self_describing_length() {
        let target = rv_target("riscv64-linux-gnu");
        let sec = attributes_section(&target);
        assert_eq!(sec.ty, elf::SHT_RISCV_ATTRIBUTES);
        let d = &sec.data;
        assert_eq!(d[0], b'A');
        // u32 段长字段 == 紧随其后的字节数
        let len = u32::from_le_bytes(d[1..5].try_into().unwrap()) as usize;
        assert_eq!(len, d.len() - 1);
        assert_eq!(&d[5..11], b"riscv\0");
        assert_eq!(d[11], 1);
        let sub = u32::from_le_bytes(d[12..16].try_into().unwrap()) as usize;
        assert_eq!(sub, d.len() - 11);
        assert_eq!(d[16], TAG_RISCV_STACK_ALIGN);
        assert_eq!(d[17], 16);
        assert_eq!(d[18], TAG_RISCV_ARCH);
        let s = std::str::from_utf8(&d[19..d.len() - 1]).unwrap();
        assert!(s.starts_with("rv64i2p1_"), "got {s}");
        assert_eq!(d[d.len() - 1], 0);
    }

    #[test]
    fn patch_elf_flags_writes_le_u32() {
        let mut out = vec![0u8; 64];
        out[..4].copy_from_slice(&elf::ELFMAG);
        out[4] = elf::ELFCLASS64;
        patch_elf_flags(&mut out, 0x5);
        assert_eq!(&out[48..52], &[0x5, 0, 0, 0]);
        // 非 ELF / 非 ELF64 输入不被破坏
        let mut junk = vec![0u8; 64];
        patch_elf_flags(&mut junk, 0x5);
        assert!(junk.iter().all(|b| *b == 0));
    }
}
