// src/codegen/arm/mod.rs - ARM backend (AAPCS, modular).
//
// Mechanically split from the original monolithic implementation. The
// split is a pure move: every method body is unchanged; only visibility
// and import paths were adjusted.
//
// Layout:
//   backend.rs            - Backend trait implementation / entry wiring
//   codegen/              - state struct, constructor, compile pipeline,
//                           function generation, output builders
//   emit/block.rs         - statement / block-item emission
//   emit/expression.rs    - gen_expr_from_ast
//   elf_attributes.rs     - .ARM.attributes 段与 EF_ARM_EABI_VER5 e_flags
//                           (ld 的 target specific data 合并必需)
//   special/inline_asm.rs - inline asm emission
//   special/float.rs      - VFPv3 float instruction emitters

mod backend;
mod codegen;
mod elf_attributes;
mod emit;
mod insn;
mod special;

#[cfg(test)]
mod tests_split;

pub(crate) use codegen::ArmCodegen;
