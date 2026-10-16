// src/codegen/arm/elf_attributes.rs — AArch32 专属 ELF 目标相关数据.
//
// 为什么需要这个文件: ARM 的 `ld` 在合并输入时校验两处 arch-specific 数据
//   1. e_flags 的 EF_ARM_EABIMASK —— dcc 原先恒写 0, 于是
//      "error: source object X has EABI version 0, but target out has EABI
//      version 5" + "failed to merge target specific data" (--target
//      arm-linux-gnueabihf 完全链接不出可执行文件);
//   2. `.ARM.attributes` 段 (SHT_ARM_ATTRIBUTES) 里的 Tag_CPU_arch /
//      Tag_ABI_VFP_args 等, 决定能否与 sysroot 的 ABI 合并。
//
// 段的字节布局与 Tag 编号都是逐字段照真值抄的:
// `arm-linux-gnueabi-gcc -march=armv7-a -mfpu=vfpv3-d16 -mfloat-abi=softfp -c`
// 的产物 (`readelf -x .ARM.attributes` / `readelf -A`), 并回读校验过。

use crate::codegen::shared::elf::{self, ElfRela, ElfSection, ElfSym};
use crate::target::Target;

// ===== EF_ARM_* (AAI / binutils include/elf/arm.h) =====
const EF_ARM_EABI_VER5: u32 = 0x0500_0000;

// ===== AAI build attribute tag 编号 =====
const TAG_CPU_NAME: u8 = 5;
const TAG_CPU_ARCH: u8 = 6;
const TAG_CPU_ARCH_PROFILE: u8 = 7;
const TAG_ARM_ISA_USE: u8 = 8;
const TAG_THUMB_ISA_USE: u8 = 9;
const TAG_FP_ARCH: u8 = 10;
const TAG_ABI_PCS_WCHAR_T: u8 = 18;
const TAG_ABI_FP_DENORMAL: u8 = 20;
const TAG_ABI_FP_EXCEPTIONS: u8 = 21;
const TAG_ABI_FP_NUMBER_MODEL: u8 = 23;
const TAG_ABI_ALIGN_NEEDED: u8 = 24;
const TAG_ABI_ALIGN_PRESERVED: u8 = 25;
const TAG_ABI_ENUM_SIZE: u8 = 26;
const TAG_ABI_VFP_ARGS: u8 = 28;
const TAG_ABI_OPTIMIZATION_GOALS: u8 = 30;
const TAG_CPU_UNALIGNED_ACCESS: u8 = 34;

/// ELF32 头里 e_flags 的字节偏移。
const ELF32_E_FLAGS_OFF: usize = 36;

/// 一个架构声明所需的三个量: Tag_CPU_arch 值、Tag_CPU_name 串、profile 字节。
/// profile 用 AAI 的 ASCII 取值 ('A'=application, 'R'=realtime, 'M'=micro)。
struct ArmArchClaim {
    arch: u8,
    name: &'static str,
    profile: u8,
    /// Tag_THUMB_ISA_use: 1=Thumb-1, 2=Thumb-2
    thumb_isa: u8,
    /// ARM (32-bit A32) ISA 是否可用 (M-profile 没有 A32)
    arm_isa: bool,
    /// 是否声明 VFP (Tag_FP_arch)
    vfp: bool,
}

/// `-march=armv*-m` / `armv7-a` 到 AAI 编号的映射。
///
/// 表里的 arch 数值不是自造的, 全部来自本机 `as -mcpu=<对应 cpu>` 产物的
/// `readelf -x .ARM.attributes` (v6S-M=12 / v7=10 / v7E-M=13 / v8-M.baseline=16)。
fn arch_claim(arch_version: Option<&str>) -> ArmArchClaim {
    match arch_version {
        Some("armv6-m") => ArmArchClaim {
            arch: 12,
            name: "6-M",
            profile: b'M',
            thumb_isa: 1,
            arm_isa: false,
            vfp: false,
        },
        Some("armv7-m") => ArmArchClaim {
            arch: 10,
            name: "7-M",
            profile: b'M',
            thumb_isa: 2,
            arm_isa: false,
            vfp: false,
        },
        Some("armv7e-m") | Some("armv8-m.main") | Some("armv8.1-m.main") => ArmArchClaim {
            arch: 13,
            name: "7E-M",
            profile: b'M',
            thumb_isa: 2,
            arm_isa: false,
            vfp: true,
        },
        Some("armv8-m.base") | Some("armv8.1-m.main-base") => ArmArchClaim {
            arch: 16,
            name: "8-M.base",
            profile: b'M',
            thumb_isa: 1,
            arm_isa: false,
            vfp: false,
        },
        _ => ArmArchClaim {
            // 默认 v7-A。WHY 不是 gcc 命令行默认的 v5T: dcc 的 ARM 后端无条件
            // 发射 ARMv6T2+/v7 才有的指令 —— MOVW/MOVT (codegen/common.rs
            // emit_load_imm 的大立即数路径)、VFP VLDR/VSTR (special/float.rs,
            // 函数序跋浮点槽位)、DMB (special/inline_asm.rs)。声明 v5T 会是
            // 假事实 (在真 armv5 上这些编码直接 SIGILL), 而 v7-A 与
            // arm-linux-gnueabihf 的 sysroot (Tag_CPU_arch: v7) 一致。
            arch: 10,
            name: "7-A",
            profile: b'A',
            thumb_isa: 2,
            arm_isa: true,
            vfp: true,
        },
    }
}

/// 目标架构声明。
fn claim(target: &Target) -> ArmArchClaim {
    arch_claim(target.arm_arch_version.as_deref())
}

/// 一个 (tag, ULEB 单位字节值) 属性对。
fn push_num(attrs: &mut Vec<u8>, tag: u8, val: u8) {
    attrs.push(tag);
    attrs.push(val);
}

/// 属性区 (tag + ULEB 值, 或 tag + NUL 结尾字符串)。
fn attributes_data(target: &Target) -> Vec<u8> {
    let c = claim(target);
    let mut attrs: Vec<u8> = Vec::new();
    attrs.push(TAG_CPU_NAME);
    attrs.extend_from_slice(c.name.as_bytes());
    attrs.push(0);
    push_num(&mut attrs, TAG_CPU_ARCH, c.arch);
    push_num(&mut attrs, TAG_CPU_ARCH_PROFILE, c.profile);
    if c.arm_isa {
        push_num(&mut attrs, TAG_ARM_ISA_USE, 1); // Tag_ARM_ISA_use: Yes
    }
    push_num(&mut attrs, TAG_THUMB_ISA_USE, c.thumb_isa);
    if c.vfp {
        // 4 = VFPv3-D16: dcc 只用到 d0..d15 (special/float.rs 的 VFP 发射器)。
        push_num(&mut attrs, TAG_FP_ARCH, 4);
    }
    push_num(&mut attrs, TAG_ABI_PCS_WCHAR_T, 4);
    push_num(&mut attrs, TAG_ABI_FP_DENORMAL, 1); // Needed
    push_num(&mut attrs, TAG_ABI_FP_EXCEPTIONS, 1); // Needed
    push_num(&mut attrs, TAG_ABI_FP_NUMBER_MODEL, 3); // IEEE 754
    push_num(&mut attrs, TAG_ABI_ALIGN_NEEDED, 1); // 8-byte
    push_num(&mut attrs, TAG_ABI_ALIGN_PRESERVED, 1); // 8-byte, except leaf SP
    push_num(&mut attrs, TAG_ABI_ENUM_SIZE, 2); // int
                                                // Tag_ABI_VFP_args (=1 "VFP registers") 只在**硬浮点参数传递**时出现, 且必须
                                                // 排在 enum_size(26) 与 optimization_goals(30) 之间 (AAI 要求 tag 升序)。
                                                // 默认不发这个 tag: dcc 的 ARM 后端浮点参数走 r0-r3 (Target::float_abi 默认
                                                // Soft), 声明 VFP 参数会被 ld 拒链 ("uses VFP register arguments, X does
                                                // not"), 而那是假事实。
    if matches!(target.float_abi, crate::cli::FloatAbi::Hard) {
        push_num(&mut attrs, TAG_ABI_VFP_ARGS, 1);
    }
    push_num(&mut attrs, TAG_ABI_OPTIMIZATION_GOALS, 6); // Aggressive Debug
    push_num(&mut attrs, TAG_CPU_UNALIGNED_ACCESS, 1); // v6 unaligned model
    attrs
}

/// 组装 `.ARM.attributes` 段内容。
///
/// 布局 (逐字节对齐真值 `.o`):
///   'A'(0x41) | u32 = 段长-1 | "aeabi\0" | u8 文件类型(1=obj) |
///   u32 = 1 + 4 + 属性区长度 | 属性区
pub(crate) fn attributes_section(target: &Target) -> ElfSection {
    let attrs = attributes_data(target);
    let vendor = b"aeabi\0";
    let total = 4 + vendor.len() + 1 + 4 + attrs.len();
    let mut data = Vec::with_capacity(1 + total);
    data.push(b'A');
    data.extend_from_slice(&(total as u32).to_le_bytes());
    data.extend_from_slice(vendor);
    data.push(1); // FT_object
    data.extend_from_slice(&(5 + attrs.len() as u32).to_le_bytes());
    data.extend_from_slice(&attrs);
    ElfSection {
        name: ".ARM.attributes".to_string(),
        data,
        ty: elf::SHT_ARM_ATTRIBUTES,
        // 真值段: 无 SHF_ALLOC, 无 merge 标志, 对齐 1。
        flags: 0,
        align: 1,
        group_name: None,
    }
}

/// e_flags: Version5 EABI。
///
/// 只写 EABI 版本、不写 EF_ARM_ABI_FLOAT_{SOFT,HARD} 位, 与真值保持一致:
/// `arm-linux-gnueabi-gcc` (含 -mfloat-abi=hard) 产的 .o 都是 0x05000000, 浮点
/// ABI 由 Tag_ABI_VFP_args 表达。写死 SOFT 位反而会让产物被真正的 armhf
/// sysroot 判为冲突。
pub(crate) fn elf_flags(_target: &Target) -> u32 {
    // EABI 版本绝不能为 0: ld 的 arm_merge_private_bfd_data 拿它与 sysroot
    // crt 的 EF_ARM_EABI_VER5 比对, 0 != 5 ⇒ 整个链接失败。
    EF_ARM_EABI_VER5
}

/// 覆写 ET_REL 头的 e_flags (只动 ARM 自己的产物路径, 理由同 riscv 侧)。
pub(crate) fn patch_elf_flags(out: &mut Vec<u8>, flags: u32) {
    if out.len() < ELF32_E_FLAGS_OFF + 4 {
        return;
    }
    if out[..4] != elf::ELFMAG || out[4] != elf::ELFCLASS32 {
        return;
    }
    out[ELF32_E_FLAGS_OFF..ELF32_E_FLAGS_OFF + 4].copy_from_slice(&flags.to_le_bytes());
}

/// ARM ET_REL 一步产出: 追加 `.ARM.attributes` + 写 e_flags。
pub(crate) fn build_rel_object(
    text: &[u8],
    rodata: &[u8],
    symbols: &[ElfSym],
    relocations: &[ElfRela],
    rodata_relocations: &[ElfRela],
    extra_sections: &[ElfSection],
    target: &Target,
) -> Vec<u8> {
    let mut secs: Vec<ElfSection> = extra_sections.to_vec();
    secs.push(attributes_section(target));
    let mut out =
        elf::build_elf32_arm(text, rodata, symbols, relocations, rodata_relocations, &secs);
    patch_elf_flags(&mut out, elf_flags(target));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::TargetTriple;

    fn arm_target(triple: &str) -> Target {
        Target::resolve(&TargetTriple::parse(triple).expect("triple"))
    }

    #[test]
    fn eabi_version5_is_never_zero_for_linux() {
        let t = arm_target("arm-linux-gnueabihf");
        // 真值: arm-linux-gnueabi-gcc 产物的 e_flags = 0x05000000。
        assert_eq!(elf_flags(&t) & 0xff00_0000, EF_ARM_EABI_VER5);
    }

    #[test]
    fn attributes_self_describing_and_no_vfp_args_tag() {
        let t = arm_target("arm-linux-gnueabihf");
        let sec = attributes_section(&t);
        assert_eq!(sec.ty, elf::SHT_ARM_ATTRIBUTES);
        let d = &sec.data;
        assert_eq!(d[0], b'A');
        let len = u32::from_le_bytes(d[1..5].try_into().unwrap()) as usize;
        assert_eq!(len, d.len() - 1);
        assert_eq!(&d[5..11], b"aeabi\0");
        let sub = u32::from_le_bytes(d[12..16].try_into().unwrap()) as usize;
        assert_eq!(sub, d.len() - 11);
        // Tag 28 (VFP 参数传递) 必须缺席, 否则与 soft-float 生成的代码不符。
        let body = &d[16..];
        let mut i = 0usize;
        while i < body.len() {
            if body[i] == 28 {
                panic!("Tag_ABI_VFP_args 不该出现在 soft-float 产物里");
            }
            i += 1;
        }
        assert!(d.windows(2).any(|w| w == [TAG_CPU_ARCH, 10]), "须声明 v7");
    }

    #[test]
    fn m_profile_claim_has_no_arm_isa() {
        let mut t = arm_target("arm-none-eabi");
        t.arm_arch_version = Some("armv6-m".to_string());
        let d = attributes_section(&t).data;
        assert!(d.windows(2).any(|w| w == [TAG_CPU_ARCH, 12]));
        assert!(!d.windows(2).any(|w| w == [TAG_ARM_ISA_USE, 1]));
    }

    #[test]
    fn patch_elf_flags_only_touches_elf32() {
        let mut out = vec![0u8; 52];
        out[..4].copy_from_slice(&elf::ELFMAG);
        out[4] = elf::ELFCLASS32;
        patch_elf_flags(&mut out, EF_ARM_EABI_VER5);
        assert_eq!(u32::from_le_bytes(out[36..40].try_into().unwrap()), EF_ARM_EABI_VER5);
    }
}
