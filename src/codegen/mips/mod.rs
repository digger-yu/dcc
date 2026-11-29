// src/codegen/mips/mod.rs - MIPS Code Generation Backend
//
// TODO: MIPS/MIPS64 code generation is incomplete: missing trait implementations,
// type mismatches, and unfinished refactoring from backup files.

mod abi;
mod baseline_mips;
mod insn;
mod registers;

pub mod mips64; // MIPS64 N64 ABI adapter (use 'pub mod' for file-level module)

// Re-export main codegen types
pub use self::mips64::Mips64Codegen;
pub use baseline_mips::MipsCodegen;
