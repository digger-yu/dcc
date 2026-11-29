// src/codegen/x86_16/object.rs —— ELF32 / EM_386 / ET_REL（SHT_REL）对象打包。
//
// 只做容器：节字节、符号、重定位都已在 `compile()` 里备好。
// 使用 `shared::elf::build_elf32_rel_sections`：`.text/.rodata/.data/.bss`
// 与自定义节（`.inittext`/`.videocards`）统一建模，每节可带自己的 `.rel.<name>`。
// `.bss` 是 `SHT_NOBITS`。

use super::{Codegen, SEC_BSS, SEC_DATA, SEC_RODATA, SEC_TEXT};
use crate::codegen::shared::elf;

fn uniform_align(a: u64) -> u64 {
    a.max(4)
}

pub fn build_object(cg: &Codegen) -> Vec<u8> {
    let mut sections = Vec::with_capacity(4 + cg.extra_sections.len());
    sections.push(elf::RelSection {
        name: ".text".to_string(),
        data: cg.code.clone(),
        ty: elf::SHT_PROGBITS,
        flags: elf::SHF_ALLOC | elf::SHF_EXECINSTR,
        align: 4,
        size: 0,
        relocs: cg.relocations.clone(),
    });
    sections.push(elf::RelSection {
        name: ".rodata".to_string(),
        data: cg.rodata.clone(),
        ty: elf::SHT_PROGBITS,
        flags: elf::SHF_ALLOC,
        align: uniform_align(cg.rodata_align),
        size: 0,
        relocs: cg.rodata_relocations.clone(),
    });
    sections.push(elf::RelSection {
        name: ".data".to_string(),
        data: cg.data.clone(),
        ty: elf::SHT_PROGBITS,
        flags: elf::SHF_ALLOC | elf::SHF_WRITE,
        align: uniform_align(cg.data_align),
        size: 0,
        relocs: cg.data_relocations.clone(),
    });
    sections.push(elf::RelSection {
        name: ".bss".to_string(),
        data: Vec::new(),
        ty: elf::SHT_NOBITS,
        flags: elf::SHF_ALLOC | elf::SHF_WRITE,
        align: uniform_align(cg.bss_align),
        size: cg.bss_size,
        relocs: Vec::new(),
    });
    for extra in &cg.extra_sections {
        sections.push(elf::RelSection {
            name: extra.name.clone(),
            data: extra.data.clone(),
            ty: extra.ty,
            flags: extra.flags,
            align: extra.align.max(1),
            size: 0,
            relocs: extra.relocs.clone(),
        });
    }
    // 固定节顺序（符号的 st_shndx 依赖它）：[.text, .rodata, .data, .bss, 自定义…]
    debug_assert_eq!(SEC_TEXT, 1);
    debug_assert_eq!(SEC_RODATA, 2);
    debug_assert_eq!(SEC_DATA, 3);
    debug_assert_eq!(SEC_BSS, 4);
    elf::build_elf32_rel_sections(elf::EM_386, &sections, &cg.symbols)
}
